//! Persistent operation history with real undo (rename, move, copy, trash,
//! batch rename, new items, extracted/compressed files).

use crate::fs_ops::delete_permanently;
use crate::trash::{copy_tree, TrashStore};
use crate::util::now_unix;
use serde::{Deserialize, Serialize};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MovePair {
    pub from: PathBuf,
    pub to: PathBuf,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RenamePair {
    pub before: PathBuf,
    pub after: PathBuf,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrashRef {
    pub id: String,
    pub original: PathBuf,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum UndoAction {
    Rename { from: PathBuf, to: PathBuf },
    Move { moves: Vec<MovePair>, #[serde(default)] dirs: Vec<PathBuf> },
    Copy { created: Vec<PathBuf> },
    Trash { items: Vec<TrashRef> },
    BatchRename { pairs: Vec<RenamePair> },
    Create { paths: Vec<PathBuf> },
    Extract { created: Vec<PathBuf> },
    Compress { created: Vec<PathBuf> },
}

impl UndoAction {
    /// Short verb shown in the History window.
    pub fn verb(&self) -> &'static str {
        match self {
            UndoAction::Rename { .. } => "Rename",
            UndoAction::Move { .. } => "Move",
            UndoAction::Copy { .. } => "Copy",
            UndoAction::Trash { .. } => "Trash",
            UndoAction::BatchRename { .. } => "Batch Rename",
            UndoAction::Create { .. } => "New Item",
            UndoAction::Extract { .. } => "Extract",
            UndoAction::Compress { .. } => "Compress",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HistoryEntry {
    pub id: u64,
    pub timestamp: u64,
    pub description: String,
    pub action: UndoAction,
    #[serde(default)]
    pub undone: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct HistoryFile {
    version: u32,
    next_id: u64,
    entries: Vec<HistoryEntry>,
}

const HISTORY_VERSION: u32 = 1;
const MAX_HISTORY: usize = 500;

#[derive(Clone, Debug)]
pub struct OperationLog {
    path: PathBuf,
    entries: Vec<HistoryEntry>,
    next_id: u64,
}

#[derive(Debug, thiserror::Error)]
pub enum UndoError {
    #[error("Nothing to undo")]
    NothingToUndo,
    #[error("{0}")]
    Message(String),
    #[error("File operation failed: {0}")]
    Io(#[from] io::Error),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UndoOutcome {
    pub entry_id: u64,
    pub description: String,
    pub verb: &'static str,
}

impl OperationLog {
    pub fn load(path: &Path) -> Self {
        if let Ok(text) = fs::read_to_string(path) {
            if let Ok(file) = serde_json::from_str::<HistoryFile>(&text) {
                if file.version == HISTORY_VERSION {
                    let next_id = file.next_id.max(file.entries.iter().map(|e| e.id + 1).max().unwrap_or(1));
                    return Self { path: path.to_path_buf(), entries: file.entries, next_id };
                }
            }
        }
        Self { path: path.to_path_buf(), entries: Vec::new(), next_id: 1 }
    }

    pub fn save(&self) -> io::Result<()> {
        if let Some(parent) = self.path.parent() {
            fs::create_dir_all(parent)?;
        }
        let file = HistoryFile { version: HISTORY_VERSION, next_id: self.next_id, entries: self.entries.clone() };
        let data = serde_json::to_vec_pretty(&file).map_err(io::Error::other)?;
        let tmp = self.path.with_extension("json.tmp");
        fs::write(&tmp, data)?;
        fs::rename(&tmp, &self.path)
    }

    /// Record a completed operation. Persistence failures are logged, not fatal.
    pub fn record(&mut self, action: UndoAction, description: impl Into<String>) -> u64 {
        let id = self.next_id;
        self.next_id += 1;
        self.entries.push(HistoryEntry {
            id,
            timestamp: now_unix(),
            description: description.into(),
            action,
            undone: false,
        });
        if self.entries.len() > MAX_HISTORY {
            let overflow = self.entries.len() - MAX_HISTORY;
            self.entries.drain(0..overflow);
        }
        if let Err(err) = self.save() {
            eprintln!("filez-manager: could not save history: {err}");
        }
        id
    }

    pub fn entries(&self) -> &[HistoryEntry] {
        &self.entries
    }

    /// Newest first for display.
    pub fn entries_newest_first(&self) -> impl Iterator<Item = &HistoryEntry> {
        self.entries.iter().rev()
    }

    pub fn can_undo(&self) -> bool {
        self.entries.iter().any(|e| !e.undone && undoable_kind(&e.action))
    }

    pub fn clear(&mut self) {
        self.entries.clear();
        let _ = self.save();
    }

    /// Undo the most recent undone-able entry. If reversing fails midway the
    /// entry stays un-undone so the user can inspect and retry.
    pub fn undo_last(&mut self, trash: &TrashStore) -> Result<UndoOutcome, UndoError> {
        let idx = self
            .entries
            .iter()
            .rposition(|e| !e.undone && undoable_kind(&e.action))
            .ok_or(UndoError::NothingToUndo)?;
        let action = self.entries[idx].action.clone();
        reverse_action(&action, trash)?;
        self.entries[idx].undone = true;
        let _ = self.save();
        Ok(UndoOutcome {
            entry_id: self.entries[idx].id,
            description: self.entries[idx].description.clone(),
            verb: action.verb(),
        })
    }
}

fn undoable_kind(action: &UndoAction) -> bool {
    !matches!(action, UndoAction::Create { paths } if paths.is_empty())
}

fn ensure_parent(path: &Path) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    Ok(())
}

fn move_back(from: &Path, to: &Path) -> io::Result<()> {
    ensure_parent(to)?;
    if fs::symlink_metadata(to).is_ok() {
        return Err(io::Error::new(io::ErrorKind::AlreadyExists, format!("“{}” already exists", to.display())));
    }
    match fs::rename(from, to) {
        Ok(()) => Ok(()),
        Err(rename_err) => {
            copy_tree(from, to)?;
            delete_permanently(from).map_err(|_| rename_err)
        }
    }
}

fn remove_created(path: &Path) -> io::Result<()> {
    match fs::symlink_metadata(path) {
        Ok(meta) => {
            if meta.is_dir() && !meta.file_type().is_symlink() {
                fs::remove_dir_all(path)
            } else {
                fs::remove_file(path)
            }
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(err),
    }
}

/// Reverse several renames/moves in two phases so swaps and chains (a→b, b→a)
/// never clobber each other.
fn reverse_in_pairs(pairs: &[(PathBuf, PathBuf)]) -> Result<(), UndoError> {
    // pairs are (current_path, target_path). Targets that are themselves being
    // moved away (swaps, chains) are fine; foreign existing targets are not.
    let currents: std::collections::HashSet<&Path> = pairs.iter().map(|(c, _)| c.as_path()).collect();
    for (current, target) in pairs {
        if fs::symlink_metadata(current).is_err() {
            return Err(UndoError::Message(format!("“{}” is no longer where it was left", current.display())));
        }
        if fs::symlink_metadata(target).is_ok() && !currents.contains(target.as_path()) {
            return Err(UndoError::Message(format!("“{}” already exists", target.display())));
        }
    }
    let mut staged: Vec<(PathBuf, PathBuf, PathBuf)> = Vec::new();
    for (index, (current, target)) in pairs.iter().enumerate() {
        let parent = current.parent().unwrap_or_else(|| Path::new("."));
        let mut tmp = parent.join(format!(".filez-undo-{index}-{}.tmp", now_unix()));
        let mut bump = 0;
        while fs::symlink_metadata(&tmp).is_ok() {
            bump += 1;
            tmp = parent.join(format!(".filez-undo-{index}-{bump}.tmp"));
        }
        ensure_parent(&tmp)?;
        if let Err(err) = fs::rename(current, &tmp) {
            for (staged_tmp, original, _) in staged.drain(..).rev() {
                let _ = fs::rename(&staged_tmp, &original);
            }
            return Err(err.into());
        }
        staged.push((tmp, current.clone(), target.clone()));
    }
    let mut errors = Vec::new();
    for (tmp, _original, target) in &staged {
        if let Err(err) = move_back(tmp, target) {
            errors.push(format!("{}: {err}", target.display()));
        }
    }
    if errors.is_empty() {
        Ok(())
    } else {
        Err(UndoError::Message(errors.join("; ")))
    }
}

fn reverse_action(action: &UndoAction, trash: &TrashStore) -> Result<(), UndoError> {
    match action {
        UndoAction::Rename { from, to } => {
            if fs::symlink_metadata(to).is_err() {
                return Err(UndoError::Message(format!("“{}” is no longer where it was left", to.display())));
            }
            if fs::symlink_metadata(from).is_ok() {
                return Err(UndoError::Message(format!("“{}” already exists", from.display())));
            }
            move_back(to, from)?;
            Ok(())
        }
        UndoAction::Move { moves, dirs } => {
            let pairs: Vec<(PathBuf, PathBuf)> = moves.iter().map(|m| (m.to.clone(), m.from.clone())).collect();
            reverse_in_pairs(&pairs)?;
            // Remove now-empty directories that the move had to create (deepest first).
            let mut sorted = dirs.clone();
            sorted.sort_by_key(|p| std::cmp::Reverse(p.components().count()));
            for dir in sorted {
                let _ = fs::remove_dir(&dir);
            }
            Ok(())
        }
        UndoAction::BatchRename { pairs } => {
            let reversed: Vec<(PathBuf, PathBuf)> = pairs.iter().rev().map(|p| (p.after.clone(), p.before.clone())).collect();
            reverse_in_pairs(&reversed)
        }
        UndoAction::Copy { created } | UndoAction::Extract { created } => {
            let mut errors = Vec::new();
            for path in created {
                if let Err(err) = remove_created(path) {
                    errors.push(format!("{}: {err}", path.display()));
                }
            }
            if errors.is_empty() {
                Ok(())
            } else {
                Err(UndoError::Message(errors.join("; ")))
            }
        }
        UndoAction::Compress { created } => {
            let mut errors = Vec::new();
            for path in created {
                if let Err(err) = remove_created(path) {
                    errors.push(format!("{}: {err}", path.display()));
                }
            }
            if errors.is_empty() {
                Ok(())
            } else {
                Err(UndoError::Message(errors.join("; ")))
            }
        }
        UndoAction::Create { paths } => {
            let mut errors = Vec::new();
            for path in paths {
                // remove_dir (not _all) so a folder the user has since filled
                // with new work is never deleted by undo.
                let result = match fs::symlink_metadata(path) {
                    Ok(meta) if meta.is_dir() && !meta.file_type().is_symlink() => {
                        if fs::read_dir(path).map(|mut d| d.next().is_none()).unwrap_or(false) {
                            fs::remove_dir(path)
                        } else {
                            Err(io::Error::new(io::ErrorKind::DirectoryNotEmpty, "the folder now contains items"))
                        }
                    }
                    Ok(_) => fs::remove_file(path),
                    Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
                    Err(err) => Err(err),
                };
                if let Err(err) = result {
                    errors.push(format!("{}: {err}", path.display()));
                }
            }
            if errors.is_empty() {
                Ok(())
            } else {
                Err(UndoError::Message(errors.join("; ")))
            }
        }
        UndoAction::Trash { items } => {
            // Validate every record first so a missing one doesn't half-undo.
            let current = trash.list();
            for item in items {
                if !current.iter().any(|t| t.id == item.id) {
                    return Err(UndoError::Message(format!("“{}” is no longer in the Trash", item.original.display())));
                }
            }
            let mut errors = Vec::new();
            for item in items {
                if let Err(err) = trash.restore(&item.id) {
                    errors.push(format!("{}: {err}", item.original.display()));
                }
            }
            if errors.is_empty() {
                Ok(())
            } else {
                Err(UndoError::Message(errors.join("; ")))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rename_and_create_undo() {
        let dir = tempfile::tempdir().unwrap();
        let log_path = dir.path().join("config/history.json");
        let trash = TrashStore::new(dir.path().join("Trash"));
        let mut log = OperationLog::load(&log_path);
        assert!(!log.can_undo());
        assert!(matches!(log.undo_last(&trash), Err(UndoError::NothingToUndo)));

        let old = dir.path().join("old.txt");
        let new = dir.path().join("new.txt");
        fs::write(&old, "x").unwrap();
        fs::rename(&old, &new).unwrap();
        log.record(UndoAction::Rename { from: old.clone(), to: new.clone() }, "Renamed old.txt");
        assert!(log.can_undo());
        let out = log.undo_last(&trash).unwrap();
        assert_eq!(out.verb, "Rename");
        assert!(old.exists() && !new.exists());

        let folder = dir.path().join("Fresh");
        fs::create_dir(&folder).unwrap();
        log.record(UndoAction::Create { paths: vec![folder.clone()] }, "New Folder");
        log.undo_last(&trash).unwrap();
        assert!(!folder.exists());

        // Undo of a folder that now has contents fails and is reported.
        let folder2 = dir.path().join("Filled");
        fs::create_dir(&folder2).unwrap();
        fs::write(folder2.join("work.txt"), "keep").unwrap();
        log.record(UndoAction::Create { paths: vec![folder2.clone()] }, "New Folder");
        let err = log.undo_last(&trash).unwrap_err();
        assert!(err.to_string().contains("contains items"), "{err}");
        assert!(folder2.exists());
    }

    #[test]
    fn copy_and_compress_undo_remove_created_files() {
        let dir = tempfile::tempdir().unwrap();
        let trash = TrashStore::new(dir.path().join("Trash"));
        let mut log = OperationLog::load(&dir.path().join("history.json"));
        let copy = dir.path().join("copy.txt");
        fs::write(&copy, "duplicate").unwrap();
        log.record(UndoAction::Copy { created: vec![copy.clone()] }, "Copied");
        log.undo_last(&trash).unwrap();
        assert!(!copy.exists());
        // Already-missing created files are tolerated.
        log.record(UndoAction::Copy { created: vec![copy.clone()] }, "Copied");
        log.undo_last(&trash).unwrap();

        let zip = dir.path().join("pack.zip");
        fs::write(&zip, "PK").unwrap();
        log.record(UndoAction::Compress { created: vec![zip.clone()] }, "Compressed");
        log.undo_last(&trash).unwrap();
        assert!(!zip.exists());
    }

    #[test]
    fn batch_rename_undo_handles_chains() {
        let dir = tempfile::tempdir().unwrap();
        let trash = TrashStore::new(dir.path().join("Trash"));
        let mut log = OperationLog::load(&dir.path().join("history.json"));
        let a = dir.path().join("a.txt");
        let b = dir.path().join("b.txt");
        fs::write(&b, "original b").unwrap();
        // Simulate a swap: a.txt was renamed to b.txt after b.txt was renamed to a.txt.
        fs::rename(&b, &a).unwrap();
        fs::write(&b, "was a").unwrap();
        let pairs = vec![
            RenamePair { before: b.clone(), after: a.clone() },
            RenamePair { before: a.clone(), after: b.clone() },
        ];
        log.record(UndoAction::BatchRename { pairs }, "Batch Rename");
        log.undo_last(&trash).unwrap();
        // Undo puts each file's original content back at its original name.
        assert_eq!(fs::read_to_string(&a).unwrap(), "was a");
        assert_eq!(fs::read_to_string(&b).unwrap(), "original b");
    }

    #[test]
    fn move_and_trash_undo_restore() {
        let dir = tempfile::tempdir().unwrap();
        let trash = TrashStore::new(dir.path().join("Trash"));
        let mut log = OperationLog::load(&dir.path().join("history.json"));
        let src = dir.path().join("src");
        let dst = dir.path().join("dst");
        fs::create_dir_all(&src).unwrap();
        fs::create_dir_all(&dst).unwrap();
        let file = src.join("f.txt");
        fs::write(&file, "hello").unwrap();
        let moved = dst.join("f.txt");
        fs::rename(&file, &moved).unwrap();
        log.record(UndoAction::Move { moves: vec![MovePair { from: file.clone(), to: moved.clone() }], dirs: vec![] }, "Moved");
        log.undo_last(&trash).unwrap();
        assert!(file.exists() && !moved.exists());

        let item = trash.trash(&file).unwrap();
        log.record(UndoAction::Trash { items: vec![TrashRef { id: item.id.clone(), original: file.clone() }] }, "Trashed");
        log.undo_last(&trash).unwrap();
        assert!(file.exists());
        assert!(trash.list().is_empty());

        // Trash undo fails cleanly when the item is already gone.
        log.record(UndoAction::Trash { items: vec![TrashRef { id: "ghost".into(), original: file.clone() }] }, "Trashed");
        assert!(log.undo_last(&trash).is_err());
        assert!(log.can_undo(), "failed undo stays available");
    }

    #[test]
    fn history_persists_and_skips_undone_entries() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("history.json");
        let trash = TrashStore::new(dir.path().join("Trash"));
        let mut log = OperationLog::load(&path);
        let a = dir.path().join("a.txt");
        let b = dir.path().join("b.txt");
        let c = dir.path().join("c.txt");
        fs::write(&a, "a").unwrap();
        fs::write(&c, "c").unwrap();
        // A rename moves a.txt to b.txt before it is logged.
        fs::rename(&a, &b).unwrap();
        log.record(UndoAction::Rename { from: a.clone(), to: b.clone() }, "first");
        log.record(UndoAction::Create { paths: vec![c.clone()] }, "second");
        drop(log);

        let mut log = OperationLog::load(&path);
        assert_eq!(log.entries().len(), 2);
        let first = log.undo_last(&trash).unwrap();
        assert_eq!(first.description, "second");
        assert!(!c.exists(), "undo of Create removed the file");
        let second = log.undo_last(&trash).unwrap();
        assert_eq!(second.description, "first");
        assert!(a.exists() && !b.exists(), "undo of Rename moved b.txt back to a.txt");
        assert!(!log.can_undo());
        drop(log);

        let log = OperationLog::load(&path);
        assert!(log.entries().iter().all(|e| e.undone), "undone flags persist");
        assert_eq!(log.entries_newest_first().count(), 2);
    }
}
