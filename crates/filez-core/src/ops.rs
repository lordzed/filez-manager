//! Background copy/move queue with pause, resume, cancel, verification,
//! conflict policies and undo metadata.

use crate::history::{MovePair, UndoAction};
use crate::trash::TrashStore;
use crate::util::{human_size, now_unix, split_ext};
use crossbeam_channel as _;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet, VecDeque};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, SystemTime};
use walkdir::WalkDir;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TransferKind {
    Copy,
    Move,
}

impl TransferKind {
    pub fn verb(self) -> &'static str {
        match self {
            TransferKind::Copy => "Copy",
            TransferKind::Move => "Move",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConflictChoice {
    Replace,
    Skip,
    KeepBoth,
}

impl ConflictChoice {
    pub fn label(self) -> &'static str {
        match self {
            ConflictChoice::Replace => "Replace",
            ConflictChoice::Skip => "Skip Existing",
            ConflictChoice::KeepBoth => "Keep Both",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum TransferState {
    Queued,
    Running,
    Paused,
    Completed,
    Failed(Vec<String>),
    Cancelled,
}

impl TransferState {
    pub fn is_terminal(&self) -> bool {
        matches!(self, TransferState::Completed | TransferState::Failed(_) | TransferState::Cancelled)
    }

    pub fn label(&self) -> String {
        match self {
            TransferState::Queued => "Queued".into(),
            TransferState::Running => "Copying".into(),
            TransferState::Paused => "Paused".into(),
            TransferState::Completed => "Completed".into(),
            TransferState::Failed(errors) => format!("{} error{}", errors.len(), if errors.len() == 1 { "" } else { "s" }),
            TransferState::Cancelled => "Cancelled".into(),
        }
    }
}

#[derive(Clone, Debug)]
pub struct TransferJob {
    pub id: u64,
    pub kind: TransferKind,
    pub sources: Vec<PathBuf>,
    pub dest_dir: PathBuf,
    pub state: TransferState,
    pub bytes_total: u64,
    pub bytes_done: u64,
    pub files_total: u64,
    pub files_done: u64,
    pub current_file: String,
    pub errors: Vec<String>,
    pub verify: bool,
    pub conflict: ConflictChoice,
    pub destinations: Vec<PathBuf>,
    pub undo: Option<UndoAction>,
    pub undo_description: String,
    pub started_at: u64,
    pub finished_at: Option<u64>,
}

impl TransferJob {
    pub fn fraction(&self) -> f32 {
        if matches!(self.state, TransferState::Completed) {
            return 1.0;
        }
        if self.bytes_total == 0 {
            return if self.state.is_terminal() { 1.0 } else { 0.0 };
        }
        (self.bytes_done as f64 / self.bytes_total as f64).clamp(0.0, 1.0) as f32
    }

    pub fn summary(&self) -> String {
        format!(
            "{} {} item{} → {}",
            self.kind.verb(),
            self.sources.len(),
            if self.sources.len() == 1 { "" } else { "s" },
            crate::util::display_path(&self.dest_dir)
        )
    }
}

#[derive(Clone, Debug)]
pub struct TransferSpec {
    pub kind: TransferKind,
    pub sources: Vec<PathBuf>,
    pub dest_dir: PathBuf,
    pub verify: bool,
    pub conflict: ConflictChoice,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConflictInfo {
    pub source: PathBuf,
    pub destination: PathBuf,
    pub source_is_dir: bool,
    pub destination_is_dir: bool,
    pub source_size: u64,
    pub destination_size: u64,
    pub source_modified: Option<SystemTime>,
    pub destination_modified: Option<SystemTime>,
    pub source_label: String,
    pub destination_label: String,
}

/// Top-level name clashes in `dest_dir` that should be resolved up front.
pub fn find_conflicts(sources: &[PathBuf], dest_dir: &Path) -> Vec<ConflictInfo> {
    let mut out = Vec::new();
    for source in sources {
        let Some(name) = source.file_name() else { continue };
        let destination = dest_dir.join(name);
        if !lexists(&destination) {
            continue;
        }
        let Ok(src_meta) = fs::symlink_metadata(source) else { continue };
        let Ok(dst_meta) = fs::symlink_metadata(&destination) else { continue };
        let src_dir = src_meta.is_dir() && !src_meta.file_type().is_symlink();
        let dst_dir = dst_meta.is_dir() && !dst_meta.file_type().is_symlink();
        let (source_size, destination_size) = if src_dir || dst_dir {
            (0, 0)
        } else {
            (src_meta.len(), dst_meta.len())
        };
        let label = |dir: bool, size: u64| if dir { "Folder".to_string() } else { human_size(size) };
        out.push(ConflictInfo {
            source: source.clone(),
            destination: destination.clone(),
            source_is_dir: src_dir,
            destination_is_dir: dst_dir,
            source_size,
            destination_size,
            source_modified: src_meta.modified().ok(),
            destination_modified: dst_meta.modified().ok(),
            source_label: label(src_dir, source_size),
            destination_label: label(dst_dir, destination_size),
        });
    }
    out
}

fn lexists(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok()
}

/// Unique path in `dir` avoiding both the filesystem and already-reserved names.
fn unique_candidate(dir: &Path, name: &str, reserved: &HashSet<PathBuf>) -> PathBuf {
    let (stem, ext) = split_ext(name);
    let first = dir.join(name);
    if !lexists(&first) && !reserved.contains(&first) {
        return first;
    }
    let mut n = 2u32;
    loop {
        let candidate = dir.join(format!("{stem} {n}{ext}"));
        if !lexists(&candidate) && !reserved.contains(&candidate) {
            return candidate;
        }
        n += 1;
        if n > 100_000 {
            return dir.join(format!("{stem} {}{ext}", now_unix()));
        }
    }
}

fn resolve_destinations(sources: &[PathBuf], dest_dir: &Path, conflict: ConflictChoice) -> Vec<PathBuf> {
    let mut reserved: HashSet<PathBuf> = HashSet::new();
    let mut out = Vec::with_capacity(sources.len());
    for source in sources {
        let Some(name) = source.file_name() else {
            out.push(dest_dir.to_path_buf());
            continue;
        };
        let name = name.to_string_lossy();
        let base = dest_dir.join(name.as_ref());
        let occupied_on_disk = lexists(&base);
        let occupied_in_batch = reserved.contains(&base);
        let dst = if occupied_on_disk || occupied_in_batch {
            match conflict {
                ConflictChoice::KeepBoth => unique_candidate(dest_dir, &name, &reserved),
                ConflictChoice::Replace if occupied_in_batch => unique_candidate(dest_dir, &name, &reserved),
                _ => base,
            }
        } else {
            base
        };
        reserved.insert(dst.clone());
        out.push(dst);
    }
    out
}

/// Recover the guard if another thread panicked while holding the lock, so a
/// failed transfer cannot cascade into panics in the UI or queue worker.
fn lock_unpoisoned<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

struct JobControl {
    paused: Mutex<bool>,
    cv: Condvar,
    cancel: AtomicBool,
}

impl JobControl {
    fn new() -> Self {
        Self { paused: Mutex::new(false), cv: Condvar::new(), cancel: AtomicBool::new(false) }
    }

    /// Block while paused. Returns false if the job should stop.
    fn checkpoint(&self) -> bool {
        if self.cancel.load(Ordering::Relaxed) {
            return false;
        }
        let mut paused = lock_unpoisoned(&self.paused);
        while *paused && !self.cancel.load(Ordering::Relaxed) {
            let (guard, _) = self
                .cv
                .wait_timeout(paused, Duration::from_millis(40))
                .unwrap_or_else(PoisonError::into_inner);
            paused = guard;
        }
        !self.cancel.load(Ordering::Relaxed)
    }

    fn set_paused(&self, paused: bool) {
        let mut guard = lock_unpoisoned(&self.paused);
        *guard = paused;
        self.cv.notify_all();
    }

    fn cancel(&self) {
        self.cancel.store(true, Ordering::Relaxed);
        let mut guard = lock_unpoisoned(&self.paused);
        *guard = false;
        self.cv.notify_all();
    }
}

struct Shared {
    jobs: Vec<Arc<Mutex<TransferJob>>>,
    queue: VecDeque<(Arc<Mutex<TransferJob>>, Arc<JobControl>)>,
    controls: HashMap<u64, Arc<JobControl>>,
    shutdown: bool,
}

pub struct TransferManager {
    shared: Arc<(Mutex<Shared>, Condvar)>,
    worker: Option<JoinHandle<()>>,
    next_id: AtomicU64,
}

impl Default for TransferManager {
    fn default() -> Self {
        Self::new()
    }
}

impl TransferManager {
    pub fn new() -> Self {
        Self::with_trash(default_trash())
    }

    /// A queue that sends replaced items to `trash`.
    pub fn with_trash(trash: TrashStore) -> Self {
        let shared = Arc::new((
            Mutex::new(Shared { jobs: Vec::new(), queue: VecDeque::new(), controls: HashMap::new(), shutdown: false }),
            Condvar::new(),
        ));
        let worker_shared = shared.clone();
        let worker = std::thread::Builder::new()
            .name("filez-transfers".into())
            .spawn(move || worker_loop(worker_shared, trash))
            .ok();
        Self { shared, worker, next_id: AtomicU64::new(1) }
    }

    /// Queue a transfer. Returns the job id immediately.
    pub fn enqueue(&self, spec: TransferSpec) -> u64 {
        self.enqueue_inner(spec, false)
    }

    #[cfg(test)]
    fn enqueue_paused(&self, spec: TransferSpec) -> u64 {
        self.enqueue_inner(spec, true)
    }

    fn enqueue_inner(&self, spec: TransferSpec, start_paused: bool) -> u64 {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let destinations = resolve_destinations(&spec.sources, &spec.dest_dir, spec.conflict);
        let dest_dir = spec.dest_dir;
        let job = TransferJob {
            id,
            kind: spec.kind,
            sources: spec.sources,
            dest_dir,
            state: if start_paused { TransferState::Paused } else { TransferState::Queued },
            bytes_total: 0,
            bytes_done: 0,
            files_total: 0,
            files_done: 0,
            current_file: String::new(),
            errors: Vec::new(),
            verify: spec.verify,
            conflict: spec.conflict,
            destinations,
            undo: None,
            undo_description: String::new(),
            started_at: 0,
            finished_at: None,
        };
        let job = Arc::new(Mutex::new(job));
        let ctl = Arc::new(JobControl::new());
        if start_paused {
            ctl.set_paused(true);
        }
        let (lock, cv) = &*self.shared;
        let mut shared = lock_unpoisoned(lock);
        // Keep memory bounded: drop the oldest finished jobs.
        if shared.jobs.len() > 300 {
            let finished: HashSet<u64> = shared
                .jobs
                .iter()
                .filter(|j| lock_unpoisoned(j).state.is_terminal())
                .map(|j| lock_unpoisoned(j).id)
                .collect();
            if !finished.is_empty() {
                shared.jobs.retain(|j| !finished.contains(&lock_unpoisoned(j).id));
                shared.controls.retain(|id, _| !finished.contains(id));
            }
        }
        shared.jobs.push(job.clone());
        shared.controls.insert(id, ctl.clone());
        shared.queue.push_back((job, ctl));
        cv.notify_one();
        id
    }

    pub fn jobs(&self) -> Vec<TransferJob> {
        let (lock, _) = &*self.shared;
        let jobs = lock_unpoisoned(lock).jobs.clone();
        jobs.iter().map(|j| lock_unpoisoned(j).clone()).collect()
    }

    pub fn job(&self, id: u64) -> Option<TransferJob> {
        let (lock, _) = &*self.shared;
        let job = lock_unpoisoned(lock)
            .jobs
            .iter()
            .find(|j| lock_unpoisoned(j).id == id)
            .cloned()?;
        let job = lock_unpoisoned(&job).clone();
        Some(job)
    }

    pub fn active_count(&self) -> usize {
        self.jobs().iter().filter(|j| !j.state.is_terminal()).count()
    }

    pub fn pause(&self, id: u64) {
        let ctl = self.control(id);
        if let Some(ctl) = ctl {
            ctl.set_paused(true);
            if let Some(job) = self.job_arc(id) {
                let mut j = lock_unpoisoned(&job);
                if matches!(j.state, TransferState::Running | TransferState::Queued) {
                    j.state = TransferState::Paused;
                }
            }
        }
    }

    pub fn resume(&self, id: u64) {
        if let Some(ctl) = self.control(id) {
            ctl.set_paused(false);
            if let Some(job) = self.job_arc(id) {
                let mut j = lock_unpoisoned(&job);
                if j.state == TransferState::Paused {
                    j.state = TransferState::Running;
                }
            }
        }
    }

    pub fn cancel(&self, id: u64) {
        if let Some(ctl) = self.control(id) {
            ctl.cancel();
            if let Some(job) = self.job_arc(id) {
                let mut j = lock_unpoisoned(&job);
                if j.state == TransferState::Queued {
                    // Never started, so there is no partial work or undo to wait for.
                    j.state = TransferState::Cancelled;
                    j.finished_at = Some(now_unix());
                }
            }
        }
    }

    /// Remove finished jobs from the queue panel.
    pub fn clear_finished(&self) {
        let (lock, _) = &*self.shared;
        let mut shared = lock_unpoisoned(lock);
        let mut keep = Vec::new();
        let mut removed = Vec::new();
        for job in shared.jobs.drain(..) {
            let j = lock_unpoisoned(&job);
            if j.state.is_terminal() {
                removed.push(j.id);
            } else {
                drop(j);
                keep.push(job);
            }
        }
        shared.jobs = keep;
        for id in removed {
            shared.controls.remove(&id);
        }
    }

    /// Take the undo record for a finished job exactly once.
    pub fn take_undo(&self, id: u64) -> Option<(UndoAction, String)> {
        let job = self.job_arc(id)?;
        let mut j = lock_unpoisoned(&job);
        let action = j.undo.take()?;
        Some((action, j.undo_description.clone()))
    }

    fn control(&self, id: u64) -> Option<Arc<JobControl>> {
        let (lock, _) = &*self.shared;
        lock_unpoisoned(lock).controls.get(&id).cloned()
    }

    fn job_arc(&self, id: u64) -> Option<Arc<Mutex<TransferJob>>> {
        let (lock, _) = &*self.shared;
        lock_unpoisoned(lock)
            .jobs
            .iter()
            .find(|j| lock_unpoisoned(j).id == id)
            .cloned()
    }
}

impl Drop for TransferManager {
    fn drop(&mut self) {
        let (lock, cv) = &*self.shared;
        let controls: Vec<Arc<JobControl>> = {
            let mut shared = lock_unpoisoned(lock);
            shared.shutdown = true;
            shared.controls.values().cloned().collect()
        };
        for ctl in controls {
            ctl.cancel();
        }
        cv.notify_all();
        if let Some(handle) = self.worker.take() {
            let _ = handle.join();
        }
    }
}

#[cfg(not(test))]
fn default_trash() -> TrashStore {
    TrashStore::default_store()
}

/// Unit tests must never write into the developer's real Trash.
#[cfg(test)]
fn default_trash() -> TrashStore {
    TrashStore::new(std::env::temp_dir().join(format!("filez-test-trash-{}", std::process::id())))
}

fn worker_loop(shared: Arc<(Mutex<Shared>, Condvar)>, trash: TrashStore) {
    let (lock, cv) = &*shared;
    loop {
        let next = {
            let mut guard = lock_unpoisoned(lock);
            loop {
                if guard.shutdown {
                    return;
                }
                if let Some(job) = guard.queue.pop_front() {
                    break job;
                }
                guard = cv.wait(guard).unwrap_or_else(PoisonError::into_inner);
            }
        };
        let (job, ctl) = next;
        execute_job(job, ctl, trash.clone());
    }
}

struct ExecCtx {
    trash: TrashStore,
    job: Arc<Mutex<TransferJob>>,
    ctl: Arc<JobControl>,
    kind: TransferKind,
    conflict: ConflictChoice,
    verify: bool,
    created: Vec<PathBuf>,
    moved: Vec<MovePair>,
    created_dirs: Vec<PathBuf>,
    errors: Vec<String>,
    cancelled: bool,
}

impl ExecCtx {
    fn checkpoint(&mut self) -> bool {
        if self.ctl.checkpoint() {
            true
        } else {
            self.cancelled = true;
            false
        }
    }

    fn update(&self, f: impl FnOnce(&mut TransferJob)) {
        if let Ok(mut job) = self.job.lock() {
            f(&mut job);
        }
    }

    fn add_bytes(&self, n: u64) {
        self.update(|j| j.bytes_done = j.bytes_done.saturating_add(n));
    }

    fn add_files(&self, n: u64) {
        self.update(|j| j.files_done = j.files_done.saturating_add(n));
    }

    fn set_current(&self, name: &str) {
        self.update(|j| j.current_file = name.to_string());
    }

    fn error(&mut self, message: String) {
        if self.cancelled {
            return;
        }
        if let Ok(mut job) = self.job.lock() {
            if job.errors.len() < 60 {
                job.errors.push(message.clone());
            }
        }
        if self.errors.len() < 60 {
            self.errors.push(message);
        }
    }

    fn record_created(&mut self, path: &Path) {
        if self.kind == TransferKind::Copy {
            self.created.push(path.to_path_buf());
        }
    }
}

fn cancelled_error() -> io::Error {
    io::Error::new(io::ErrorKind::Interrupted, "Cancelled")
}

fn tree_totals(path: &Path) -> (u64, u64) {
    let Ok(meta) = fs::symlink_metadata(path) else { return (0, 0) };
    if !meta.is_dir() || meta.file_type().is_symlink() {
        return (if meta.file_type().is_symlink() { 0 } else { meta.len() }, 1);
    }
    let mut bytes = 0u64;
    let mut files = 0u64;
    for entry in WalkDir::new(path).follow_links(false).into_iter().flatten() {
        if entry.file_type().is_file() {
            if let Ok(meta) = entry.metadata() {
                bytes = bytes.saturating_add(meta.len());
                files += 1;
            }
        }
    }
    (bytes, files)
}

fn skip_progress(ctx: &mut ExecCtx, src: &Path) {
    let (bytes, files) = tree_totals(src);
    ctx.add_bytes(bytes);
    ctx.add_files(files);
}

/// Decide where an entry should be written given the conflict policy.
/// `Ok(None)` means skip. Directories merging into directories reuse `dst`.
fn resolve_target(ctx: &ExecCtx, src: &Path, dst: &Path) -> io::Result<Option<PathBuf>> {
    if !lexists(dst) {
        return Ok(Some(dst.to_path_buf()));
    }
    let src_meta = fs::symlink_metadata(src)?;
    let Ok(dst_meta) = fs::symlink_metadata(dst) else { return Ok(Some(dst.to_path_buf())) };
    let src_is_dir = src_meta.is_dir() && !src_meta.file_type().is_symlink();
    let dst_is_dir = dst_meta.is_dir() && !dst_meta.file_type().is_symlink();
    if src_is_dir && dst_is_dir {
        return Ok(Some(dst.to_path_buf()));
    }
    match ctx.conflict {
        ConflictChoice::Skip => Ok(None),
        ConflictChoice::Replace => Ok(Some(dst.to_path_buf())),
        ConflictChoice::KeepBoth => {
            let parent = dst.parent().unwrap_or_else(|| Path::new("."));
            let name = dst.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "Untitled".into());
            Ok(Some(unique_candidate(parent, &name, &HashSet::new())))
        }
    }
}

fn temp_path_near(dst: &Path) -> PathBuf {
    static COUNTER: AtomicU64 = AtomicU64::new(1);
    let parent = dst.parent().unwrap_or_else(|| Path::new("."));
    let pid = std::process::id();
    loop {
        let n = COUNTER.fetch_add(1, Ordering::Relaxed);
        let candidate = parent.join(format!(".filez-copy-{pid}-{n}.tmp"));
        if !lexists(&candidate) {
            return candidate;
        }
    }
}

/// True when both paths name the same item on disk, even through a symlinked
/// parent folder. A symlink and its target are different items.
fn same_entry(a: &Path, b: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        match (fs::symlink_metadata(a), fs::symlink_metadata(b)) {
            (Ok(x), Ok(y)) => x.dev() == y.dev() && x.ino() == y.ino(),
            _ => false,
        }
    }
    #[cfg(not(unix))]
    {
        match (fs::canonicalize(a), fs::canonicalize(b)) {
            (Ok(x), Ok(y)) => x == y,
            _ => false,
        }
    }
}

/// True when `path` sits under the real folder `dir`, following symlinked parents.
fn is_inside(path: &Path, dir: &Path) -> bool {
    if !fs::symlink_metadata(dir).map(|m| m.is_dir()).unwrap_or(false) {
        return false;
    }
    let Some(parent) = path.parent() else { return false };
    match (fs::canonicalize(parent), fs::canonicalize(dir)) {
        (Ok(parent), Ok(dir)) => parent.starts_with(dir),
        _ => false,
    }
}

/// Make way for `src` at `dst` by moving what is there to the Trash. Refuses
/// unless the user chose Replace.
fn trash_replaced(ctx: &ExecCtx, src: &Path, dst: &Path) -> io::Result<()> {
    if !lexists(dst) {
        return Ok(());
    }
    if ctx.conflict != ConflictChoice::Replace {
        return Err(io::Error::new(io::ErrorKind::AlreadyExists, "An item appeared at the destination"));
    }
    if is_inside(src, dst) {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "Cannot replace a folder that contains the source"));
    }
    ctx.trash.trash(dst)?;
    Ok(())
}

/// Copy a regular file via a temp sibling, updating progress. The destination
/// is replaced only after the copy (and optional verification) succeeds.
fn copy_file_via_temp(ctx: &mut ExecCtx, src: &Path, dst: &Path) -> io::Result<()> {
    let parent = dst.parent().unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent)?;
    let temp = temp_path_near(dst);
    let result = (|| -> io::Result<()> {
        let mut input = File::open(src)?;
        let mut output = OpenOptions::new().write(true).create_new(true).open(&temp)?;
        let mut buffer = vec![0u8; 256 * 1024];
        loop {
            if !ctx.checkpoint() {
                return Err(cancelled_error());
            }
            let read = input.read(&mut buffer)?;
            if read == 0 {
                break;
            }
            output.write_all(&buffer[..read])?;
            ctx.add_bytes(read as u64);
        }
        output.flush()?;
        let src_meta = fs::metadata(src)?;
        drop(output);
        if ctx.verify {
            verify_files(src, &temp)?;
        }
        let _ = OpenOptions::new().write(true).open(&temp).and_then(|f| f.set_modified(src_meta.modified().unwrap_or(SystemTime::UNIX_EPOCH)));
        let _ = fs::set_permissions(&temp, src_meta.permissions());
        if !ctx.checkpoint() {
            return Err(cancelled_error());
        }
        trash_replaced(ctx, src, dst)?;
        fs::rename(&temp, dst)?;
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temp);
    }
    result
}

fn verify_files(a: &Path, b: &Path) -> io::Result<()> {
    let meta_a = fs::metadata(a)?;
    let meta_b = fs::metadata(b)?;
    if meta_a.len() != meta_b.len() {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "Verification failed: size differs"));
    }
    let mut fa = File::open(a)?;
    let mut fb = File::open(b)?;
    let mut ba = vec![0u8; 256 * 1024];
    let mut bb = vec![0u8; 256 * 1024];
    loop {
        let na = fa.read(&mut ba)?;
        let nb = fb.read(&mut bb)?;
        if na != nb || ba[..na] != bb[..nb] {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "Verification failed: contents differ"));
        }
        if na == 0 {
            break;
        }
    }
    Ok(())
}

fn copy_symlink(src: &Path, dst: &Path) -> io::Result<()> {
    let target = fs::read_link(src)?;
    if let Some(parent) = dst.parent() {
        fs::create_dir_all(parent)?;
    }
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(&target, dst)
    }
    #[cfg(windows)]
    {
        let is_dir = fs::metadata(src).map(|m| m.is_dir()).unwrap_or(false);
        if is_dir {
            std::os::windows::fs::symlink_dir(&target, dst)
        } else {
            std::os::windows::fs::symlink_file(&target, dst)
        }
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = target;
        fs::copy(src, dst).map(|_| ())
    }
}

/// Handle one entry (file, symlink or directory) with conflict resolution.
/// `record_undo` controls whether newly created Copy paths are recorded; Move
/// recording always happens through `ctx.moved` / `ctx.created_dirs`.
fn copy_entry(ctx: &mut ExecCtx, src: &Path, dst: &Path, record_undo: bool) -> io::Result<()> {
    if !ctx.checkpoint() {
        return Err(cancelled_error());
    }
    let src_meta = fs::symlink_metadata(src)?;
    let name = src.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let Some(target) = resolve_target(ctx, src, dst)? else {
        skip_progress(ctx, src);
        return Ok(());
    };
    let src_is_link = src_meta.file_type().is_symlink();
    let src_is_dir = src_meta.is_dir() && !src_is_link;

    if same_entry(src, &target) {
        skip_progress(ctx, src);
        ctx.error(format!("{}: source and destination are the same item", src.display()));
        return Ok(());
    }
    if src_is_dir && is_inside(&target, src) {
        skip_progress(ctx, src);
        ctx.error(format!("{}: cannot place a folder inside itself", src.display()));
        return Ok(());
    }

    if src_is_dir {
        ctx.set_current(&name);
        let target_existed = lexists(&target);
        // Fast path: moving a directory to a fresh name is a single rename.
        if ctx.kind == TransferKind::Move && !target_existed {
            if let Some(parent) = target.parent() {
                fs::create_dir_all(parent)?;
            }
            let totals = tree_totals(src);
            if fs::rename(src, &target).is_ok() {
                ctx.add_bytes(totals.0);
                ctx.add_files(totals.1);
                ctx.moved.push(MovePair { from: src.to_path_buf(), to: target });
                return Ok(());
            }
            // Different filesystem: fall through to recursive copy + delete.
        }
        // Replace a non-directory that occupies this directory's name.
        let target_existed = lexists(&target);
        let dst_is_dir = fs::symlink_metadata(&target)
            .map(|m| m.is_dir() && !m.file_type().is_symlink())
            .unwrap_or(false);
        if target_existed && !dst_is_dir {
            trash_replaced(ctx, src, &target)?;
        }
        let created_new = !target_existed || !dst_is_dir;
        if created_new {
            fs::create_dir_all(&target)?;
            match ctx.kind {
                TransferKind::Copy => {
                    if record_undo && !target_existed {
                        ctx.record_created(&target);
                    }
                }
                TransferKind::Move => ctx.created_dirs.push(target.clone()),
            }
        }
        let child_record = match ctx.kind {
            TransferKind::Copy => record_undo && !created_new,
            TransferKind::Move => record_undo,
        };
        let result = copy_dir_children(ctx, src, &target, child_record);
        if ctx.kind == TransferKind::Copy {
            let _ = fs::set_permissions(&target, src_meta.permissions());
            if let Ok(modified) = src_meta.modified() {
                if let Ok(dir) = OpenOptions::new().read(true).open(&target) {
                    let _ = dir.set_modified(modified);
                }
            }
        }
        if ctx.kind == TransferKind::Move {
            // Only removes the directory once every child has moved out; skipped
            // children keep the source folder alive.
            let _ = fs::remove_dir(src);
        }
        return result;
    }

    // Files and symlinks.
    ctx.set_current(&name);
    let existed = lexists(&target);

    if src_is_link {
        if ctx.kind == TransferKind::Move && !existed {
            if let Some(parent) = target.parent() {
                fs::create_dir_all(parent)?;
            }
            if fs::rename(src, &target).is_ok() {
                ctx.add_files(1);
                ctx.moved.push(MovePair { from: src.to_path_buf(), to: target });
                return Ok(());
            }
        }
        if existed {
            trash_replaced(ctx, src, &target)?;
        }
        if ctx.kind == TransferKind::Copy {
            copy_symlink(src, &target)?;
            if record_undo && !existed {
                ctx.record_created(&target);
            }
            ctx.add_files(1);
        } else {
            copy_symlink(src, &target)?;
            fs::remove_file(src)?;
            ctx.moved.push(MovePair { from: src.to_path_buf(), to: target });
            ctx.add_files(1);
        }
        return Ok(());
    }

    // Regular file.
    let size = src_meta.len();
    if ctx.kind == TransferKind::Copy {
        copy_file_via_temp(ctx, src, &target)?;
        if record_undo && !existed {
            ctx.record_created(&target);
        }
        ctx.add_files(1);
        return Ok(());
    }

    // Move: try a direct rename when the destination is free.
    if !existed {
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent)?;
        }
        match fs::rename(src, &target) {
            Ok(()) => {
                ctx.add_bytes(size);
                ctx.add_files(1);
                ctx.moved.push(MovePair { from: src.to_path_buf(), to: target });
                return Ok(());
            }
            Err(_) => {
                // Cross-device: copy safely, then remove the original.
                copy_file_via_temp(ctx, src, &target)?;
                fs::remove_file(src)?;
                ctx.add_files(1);
                ctx.moved.push(MovePair { from: src.to_path_buf(), to: target });
                return Ok(());
            }
        }
    }
    // Destination existed (Replace): bulk-free overwrite via temp copy, then
    // delete the source only after the destination is safely in place.
    copy_file_via_temp(ctx, src, &target)?;
    fs::remove_file(src)?;
    ctx.add_files(1);
    ctx.moved.push(MovePair { from: src.to_path_buf(), to: target });
    Ok(())
}

fn copy_dir_children(ctx: &mut ExecCtx, src_dir: &Path, dst_dir: &Path, record_undo: bool) -> io::Result<()> {
    let read = fs::read_dir(src_dir)?;
    for entry in read {
        if !ctx.checkpoint() {
            return Err(cancelled_error());
        }
        let entry = match entry {
            Ok(entry) => entry,
            Err(err) => {
                ctx.error(format!("{}: {err}", src_dir.display()));
                continue;
            }
        };
        let child_src = entry.path();
        let child_dst = dst_dir.join(entry.file_name());
        if let Err(err) = copy_entry(ctx, &child_src, &child_dst, record_undo) {
            if ctx.cancelled || err.kind() == io::ErrorKind::Interrupted {
                ctx.cancelled = true;
                return Err(cancelled_error());
            }
            ctx.error(format!("{}: {err}", child_src.display()));
        }
    }
    Ok(())
}

fn execute_job(job: Arc<Mutex<TransferJob>>, ctl: Arc<JobControl>, trash: TrashStore) {
    let (kind, sources, destinations, conflict, verify, dest_dir) = {
        let mut j = match job.lock() {
            Ok(j) => j,
            Err(_) => return,
        };
        if ctl.cancel.load(Ordering::Relaxed) {
            j.state = TransferState::Cancelled;
            j.finished_at = Some(now_unix());
            return;
        }
        let paused_at_start = *lock_unpoisoned(&ctl.paused);
        j.state = if paused_at_start { TransferState::Paused } else { TransferState::Running };
        j.started_at = now_unix();
        (j.kind, j.sources.clone(), j.destinations.clone(), j.conflict, j.verify, j.dest_dir.clone())
    };

    let mut ctx = ExecCtx {
        trash,
        job: job.clone(),
        ctl: ctl.clone(),
        kind,
        conflict,
        verify,
        created: Vec::new(),
        moved: Vec::new(),
        created_dirs: Vec::new(),
        errors: Vec::new(),
        cancelled: false,
    };

    // Plan totals before transferring so progress bars are meaningful.
    let totals: Vec<(u64, u64)> = sources
        .iter()
        .map(|src| if lexists(src) { tree_totals(src) } else { (0, 0) })
        .collect();
    let total_bytes: u64 = totals.iter().map(|t| t.0).sum();
    let total_files: u64 = totals.iter().map(|t| t.1).sum();
    ctx.update(|j| {
        j.bytes_total = total_bytes;
        j.files_total = total_files;
    });

    for (index, src) in sources.iter().enumerate() {
        if !ctx.checkpoint() {
            break;
        }
        let Some(dst) = destinations.get(index) else { continue };
        if !lexists(src) {
            ctx.error(format!("“{}” is no longer there", src.display()));
            continue;
        }
        if let Some(parent) = dst.parent() {
            if parent != dest_dir && !parent.exists() {
                let _ = fs::create_dir_all(parent);
            }
        }
        let existed_before = lexists(dst);
        if let Err(err) = copy_entry(&mut ctx, src, dst, true) {
            if ctx.cancelled || err.kind() == io::ErrorKind::Interrupted {
                ctx.cancelled = true;
                break;
            }
            ctx.error(format!("{}: {err}", src.display()));
            // A fresh top-level destination that failed may still exist as a
            // partial directory; keep it recorded for undo via the entry.
            let _ = existed_before;
        }
    }

    let undo = match kind {
        TransferKind::Copy if !ctx.created.is_empty() => Some(UndoAction::Copy { created: ctx.created.clone() }),
        TransferKind::Move if !ctx.moved.is_empty() || !ctx.created_dirs.is_empty() => {
            Some(UndoAction::Move { moves: ctx.moved.clone(), dirs: ctx.created_dirs.clone() })
        }
        _ => None,
    };
    let n = sources.len();
    let undo_description = format!("{} {} item{}", kind.verb(), n, if n == 1 { "" } else { "s" });

    let state = if ctx.cancelled {
        TransferState::Cancelled
    } else if !ctx.errors.is_empty() {
        TransferState::Failed(ctx.errors.clone())
    } else {
        TransferState::Completed
    };
    if let Ok(mut j) = job.lock() {
        j.state = state;
        j.errors = ctx.errors;
        j.undo = undo;
        j.undo_description = undo_description;
        j.finished_at = Some(now_unix());
        j.current_file.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    fn wait_terminal(manager: &TransferManager, id: u64) -> TransferJob {
        let deadline = Instant::now() + Duration::from_secs(15);
        loop {
            if let Some(job) = manager.job(id) {
                if job.state.is_terminal() {
                    return job;
                }
            }
            assert!(Instant::now() < deadline, "job did not finish in time");
            std::thread::sleep(Duration::from_millis(15));
        }
    }

    fn spec(kind: TransferKind, sources: &[&Path], dest: &Path, conflict: ConflictChoice) -> TransferSpec {
        TransferSpec {
            kind,
            sources: sources.iter().map(|p| p.to_path_buf()).collect(),
            dest_dir: dest.to_path_buf(),
            verify: true,
            conflict,
        }
    }

    #[test]
    fn copies_files_and_folders_with_progress_and_undo() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("src");
        let dest = dir.path().join("dest");
        fs::create_dir_all(src.join("project/sub")).unwrap();
        fs::create_dir_all(&dest).unwrap();
        fs::write(src.join("project/a.txt"), vec![b'a'; 400_000]).unwrap();
        fs::write(src.join("project/sub/b.txt"), b"hello").unwrap();
        fs::write(src.join("loose.txt"), b"loose").unwrap();

        let manager = TransferManager::new();
        let id = manager.enqueue(spec(
            TransferKind::Copy,
            &[&src.join("project"), &src.join("loose.txt")],
            &dest,
            ConflictChoice::Replace,
        ));
        let job = wait_terminal(&manager, id);
        assert_eq!(job.state, TransferState::Completed, "{:?}", job.errors);
        // project/a.txt (400,000) + project/sub/b.txt (5) + loose.txt (5)
        assert_eq!(job.bytes_total, 400_010);
        assert_eq!(job.bytes_done, 400_010);
        assert_eq!(job.files_total, 3);
        assert_eq!(job.files_done, 3);
        assert_eq!(job.fraction(), 1.0);
        assert_eq!(fs::read(dest.join("project/a.txt")).unwrap(), vec![b'a'; 400_000]);
        assert_eq!(fs::read_to_string(dest.join("project/sub/b.txt")).unwrap(), "hello");
        assert_eq!(fs::read_to_string(dest.join("loose.txt")).unwrap(), "loose");
        assert!(src.join("project/a.txt").exists());

        let (action, description) = manager.take_undo(id).unwrap();
        assert_eq!(description, "Copy 2 items");
        match &action {
            UndoAction::Copy { created } => {
                assert_eq!(created.len(), 2);
                assert!(created.contains(&dest.join("project")));
                assert!(created.contains(&dest.join("loose.txt")));
            }
            other => panic!("unexpected undo {other:?}"),
        }
        assert!(manager.take_undo(id).is_none());
        let trash = crate::trash::TrashStore::new(dir.path().join("Trash"));
        let mut log = crate::history::OperationLog::load(&dir.path().join("history.json"));
        log.record(action, description);
        log.undo_last(&trash).unwrap();
        assert!(!dest.join("project").exists());
        assert!(!dest.join("loose.txt").exists());
        assert!(src.join("project/a.txt").exists());
    }

    #[test]
    fn conflict_policies_behave_as_labelled() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("src");
        let dest = dir.path().join("dest");
        fs::create_dir_all(&src).unwrap();
        fs::create_dir_all(&dest).unwrap();
        fs::write(src.join("dup.txt"), "new content").unwrap();
        fs::write(dest.join("dup.txt"), "old content").unwrap();

        let manager = TransferManager::new();

        // Skip
        let id = manager.enqueue(spec(TransferKind::Copy, &[&src.join("dup.txt")], &dest, ConflictChoice::Skip));
        let job = wait_terminal(&manager, id);
        assert_eq!(job.state, TransferState::Completed);
        assert_eq!(fs::read_to_string(dest.join("dup.txt")).unwrap(), "old content");
        assert!(manager.take_undo(id).is_none(), "nothing created -> no undo");
        assert_eq!(job.bytes_done, job.bytes_total);

        // Keep Both
        let id = manager.enqueue(spec(TransferKind::Copy, &[&src.join("dup.txt")], &dest, ConflictChoice::KeepBoth));
        let job = wait_terminal(&manager, id);
        assert_eq!(job.state, TransferState::Completed);
        assert_eq!(fs::read_to_string(dest.join("dup.txt")).unwrap(), "old content");
        assert_eq!(fs::read_to_string(dest.join("dup 2.txt")).unwrap(), "new content");
        let (action, _) = manager.take_undo(id).unwrap();
        assert!(matches!(action, UndoAction::Copy { created } if created == vec![dest.join("dup 2.txt")]));

        // Replace
        let id = manager.enqueue(spec(TransferKind::Copy, &[&src.join("dup.txt")], &dest, ConflictChoice::Replace));
        let job = wait_terminal(&manager, id);
        assert_eq!(job.state, TransferState::Completed);
        assert_eq!(fs::read_to_string(dest.join("dup.txt")).unwrap(), "new content");
    }

    #[test]
    fn conflicts_are_detected_up_front() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("src");
        let dest = dir.path().join("dest");
        fs::create_dir_all(&src).unwrap();
        fs::create_dir_all(dest.join("folder")).unwrap();
        fs::write(src.join("a.txt"), "newer").unwrap();
        fs::write(dest.join("a.txt"), "older").unwrap();
        fs::write(src.join("fresh.txt"), "fresh").unwrap();
        fs::create_dir_all(src.join("folder")).unwrap();
        let conflicts = find_conflicts(&[src.join("a.txt"), src.join("fresh.txt"), src.join("folder")], &dest);
        assert_eq!(conflicts.len(), 2);
        assert_eq!(conflicts[0].source, src.join("a.txt"));
        assert_eq!(conflicts[0].source_size, 5);
        assert_eq!(conflicts[0].destination_size, 5);
        assert!(conflicts[1].source_is_dir && conflicts[1].destination_is_dir);
        assert!(find_conflicts(&[src.join("fresh.txt")], &dest).is_empty());
    }

    #[test]
    fn moves_files_and_directories_and_can_undo() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("src");
        let dest = dir.path().join("dest");
        fs::create_dir_all(src.join("tree/sub")).unwrap();
        fs::create_dir_all(&dest).unwrap();
        fs::write(src.join("a.txt"), "alpha").unwrap();
        fs::write(src.join("tree/sub/deep.txt"), "deep").unwrap();

        let manager = TransferManager::new();
        let id = manager.enqueue(spec(
            TransferKind::Move,
            &[&src.join("a.txt"), &src.join("tree")],
            &dest,
            ConflictChoice::Replace,
        ));
        let job = wait_terminal(&manager, id);
        assert_eq!(job.state, TransferState::Completed, "{:?}", job.errors);
        assert!(!src.join("a.txt").exists());
        assert!(!src.join("tree").exists());
        assert_eq!(fs::read_to_string(dest.join("a.txt")).unwrap(), "alpha");
        assert_eq!(fs::read_to_string(dest.join("tree/sub/deep.txt")).unwrap(), "deep");
        assert_eq!(job.bytes_done, job.bytes_total);

        let (action, description) = manager.take_undo(id).unwrap();
        assert_eq!(description, "Move 2 items");
        let trash = crate::trash::TrashStore::new(dir.path().join("Trash"));
        let mut log = crate::history::OperationLog::load(&dir.path().join("history.json"));
        log.record(action, description);
        log.undo_last(&trash).unwrap();
        assert_eq!(fs::read_to_string(src.join("a.txt")).unwrap(), "alpha");
        assert_eq!(fs::read_to_string(src.join("tree/sub/deep.txt")).unwrap(), "deep");
        assert!(!dest.join("a.txt").exists());
        assert!(!dest.join("tree").exists());
    }

    #[test]
    fn merges_folders_with_policy() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("src");
        let dest = dir.path().join("dest");
        fs::create_dir_all(src.join("folder")).unwrap();
        fs::create_dir_all(dest.join("folder")).unwrap();
        fs::write(src.join("folder/same.txt"), "source").unwrap();
        fs::write(src.join("folder/new.txt"), "new").unwrap();
        fs::write(dest.join("folder/same.txt"), "existing").unwrap();
        fs::write(dest.join("folder/keep.txt"), "existing only").unwrap();

        let manager = TransferManager::new();
        // Skip keeps the existing conflicting file but merges new siblings.
        let id = manager.enqueue(spec(TransferKind::Copy, &[&src.join("folder")], &dest, ConflictChoice::Skip));
        let job = wait_terminal(&manager, id);
        assert_eq!(job.state, TransferState::Completed, "{:?}", job.errors);
        assert_eq!(fs::read_to_string(dest.join("folder/same.txt")).unwrap(), "existing");
        assert_eq!(fs::read_to_string(dest.join("folder/new.txt")).unwrap(), "new");
        assert_eq!(fs::read_to_string(dest.join("folder/keep.txt")).unwrap(), "existing only");
        match manager.take_undo(id).unwrap().0 {
            UndoAction::Copy { created } => {
                assert_eq!(created, vec![dest.join("folder").join("new.txt")]);
            }
            other => panic!("unexpected {other:?}"),
        }

        // Keep Both renames the conflicting top-level folder and copies it whole.
        let id = manager.enqueue(spec(TransferKind::Copy, &[&src.join("folder")], &dest, ConflictChoice::KeepBoth));
        let job = wait_terminal(&manager, id);
        assert_eq!(job.state, TransferState::Completed, "{:?}", job.errors);
        assert_eq!(fs::read_to_string(dest.join("folder/same.txt")).unwrap(), "existing");
        let copied = job.destinations[0].clone();
        assert_ne!(copied, dest.join("folder"));
        assert_eq!(copied.file_name().unwrap().to_string_lossy(), "folder 2");
        assert_eq!(fs::read_to_string(copied.join("same.txt")).unwrap(), "source");
        assert_eq!(fs::read_to_string(copied.join("new.txt")).unwrap(), "new");

        // Replace merges and overwrites.
        fs::write(src.join("folder/same.txt"), "source 2").unwrap();
        let id = manager.enqueue(spec(TransferKind::Copy, &[&src.join("folder")], &dest, ConflictChoice::Replace));
        let job = wait_terminal(&manager, id);
        assert_eq!(job.state, TransferState::Completed);
        assert_eq!(fs::read_to_string(dest.join("folder/same.txt")).unwrap(), "source 2");
        assert_eq!(fs::read_to_string(dest.join("folder/keep.txt")).unwrap(), "existing only");
    }

    #[test]
    fn move_into_existing_folder_merges_and_undo_restores() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("src");
        let dest = dir.path().join("dest");
        fs::create_dir_all(src.join("folder/inner")).unwrap();
        fs::create_dir_all(dest.join("folder")).unwrap();
        fs::write(src.join("folder/fresh.txt"), "fresh").unwrap();
        fs::write(src.join("folder/inner/deep.txt"), "deep").unwrap();
        fs::write(dest.join("folder/existing.txt"), "existing").unwrap();

        let manager = TransferManager::new();
        let id = manager.enqueue(spec(TransferKind::Move, &[&src.join("folder")], &dest, ConflictChoice::Replace));
        let job = wait_terminal(&manager, id);
        assert_eq!(job.state, TransferState::Completed, "{:?}", job.errors);
        assert_eq!(fs::read_to_string(dest.join("folder/fresh.txt")).unwrap(), "fresh");
        assert_eq!(fs::read_to_string(dest.join("folder/inner/deep.txt")).unwrap(), "deep");
        assert_eq!(fs::read_to_string(dest.join("folder/existing.txt")).unwrap(), "existing");
        assert!(!src.join("folder").exists());

        let (action, description) = manager.take_undo(id).unwrap();
        let trash = crate::trash::TrashStore::new(dir.path().join("Trash"));
        let mut log = crate::history::OperationLog::load(&dir.path().join("history.json"));
        log.record(action, description);
        log.undo_last(&trash).unwrap();
        assert_eq!(fs::read_to_string(src.join("folder/fresh.txt")).unwrap(), "fresh");
        assert_eq!(fs::read_to_string(src.join("folder/inner/deep.txt")).unwrap(), "deep");
        assert_eq!(fs::read_to_string(dest.join("folder/existing.txt")).unwrap(), "existing");
        assert!(!dest.join("folder/fresh.txt").exists());
        assert!(!dest.join("folder/inner").exists());
        assert_eq!(fs::read_to_string(src.join("folder/inner/deep.txt")).unwrap(), "deep");
    }

    #[test]
    fn pause_resume_and_cancel_work() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("src");
        let dest = dir.path().join("dest");
        fs::create_dir_all(&src).unwrap();
        fs::create_dir_all(&dest).unwrap();
        // Large enough that the transfer lasts long enough to pause (16 MB).
        fs::write(src.join("big.bin"), vec![7u8; 16 * 1024 * 1024]).unwrap();

        let manager = TransferManager::new();
        let id = manager.enqueue_paused(spec(TransferKind::Copy, &[&src.join("big.bin")], &dest, ConflictChoice::Replace));
        std::thread::sleep(Duration::from_millis(120));
        let paused = manager.job(id).unwrap();
        assert_eq!(paused.state, TransferState::Paused, "{:?}", paused.state);
        let done_before = paused.bytes_done;
        std::thread::sleep(Duration::from_millis(100));
        assert_eq!(manager.job(id).unwrap().bytes_done, done_before, "no progress while paused");
        assert!(!dest.join("big.bin").exists(), "nothing should land while paused");
        assert!(done_before < 16 * 1024 * 1024, "pause should catch it mid-transfer");

        manager.resume(id);
        let job = wait_terminal(&manager, id);
        assert_eq!(job.state, TransferState::Completed, "{:?}", job.errors);
        assert_eq!(fs::metadata(dest.join("big.bin")).unwrap().len(), 16 * 1024 * 1024);

        // Cancel a paused job mid-transfer.
        fs::write(src.join("second.bin"), vec![1u8; 16 * 1024 * 1024]).unwrap();
        let id2 = manager.enqueue_paused(spec(TransferKind::Copy, &[&src.join("second.bin")], &dest, ConflictChoice::Replace));
        manager.cancel(id2);
        let job2 = wait_terminal(&manager, id2);
        assert!(matches!(job2.state, TransferState::Cancelled | TransferState::Failed(_)), "{:?}", job2.state);
        // No partial file or temp files are left behind.
        let leftovers: Vec<_> = fs::read_dir(&dest)
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|n| n.contains("second") || n.contains(".tmp"))
            .collect();
        assert!(leftovers.is_empty(), "leftovers: {leftovers:?}");
    }

    #[test]
    fn missing_source_reports_failure_without_crashing() {
        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().join("dest");
        fs::create_dir_all(&dest).unwrap();
        let manager = TransferManager::new();
        let id = manager.enqueue(spec(TransferKind::Copy, &[&dir.path().join("ghost.txt")], &dest, ConflictChoice::Replace));
        let job = wait_terminal(&manager, id);
        assert!(matches!(job.state, TransferState::Failed(_)));
        assert!(manager.take_undo(id).is_none());
    }

    #[test]
    fn replacing_an_item_with_itself_keeps_it_and_records_no_undo() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("a.txt");
        let folder = dir.path().join("folder");
        fs::write(&file, "alpha").unwrap();
        fs::create_dir_all(&folder).unwrap();
        fs::write(folder.join("b.txt"), "beta").unwrap();

        let manager = TransferManager::with_trash(TrashStore::new(dir.path().join("Trash")));
        for kind in [TransferKind::Copy, TransferKind::Move] {
            let id = manager.enqueue(spec(kind, &[&file, &folder], dir.path(), ConflictChoice::Replace));
            let job = wait_terminal(&manager, id);
            assert!(matches!(job.state, TransferState::Failed(_)), "{:?}", job.state);
            assert!(manager.take_undo(id).is_none());
            assert_eq!(fs::read_to_string(&file).unwrap(), "alpha");
            assert_eq!(fs::read_to_string(folder.join("b.txt")).unwrap(), "beta");
        }
    }

    #[cfg(unix)]
    #[test]
    fn symlinked_destinations_cannot_destroy_or_recurse() {
        let dir = tempfile::tempdir().unwrap();
        let real = dir.path().join("real");
        fs::create_dir_all(real.join("folder")).unwrap();
        fs::write(real.join("a.txt"), "alpha").unwrap();
        let alias = dir.path().join("alias");
        std::os::unix::fs::symlink(&real, &alias).unwrap();
        let inner_alias = dir.path().join("inner");
        std::os::unix::fs::symlink(real.join("folder"), &inner_alias).unwrap();

        let manager = TransferManager::with_trash(TrashStore::new(dir.path().join("Trash")));
        let id = manager.enqueue(spec(TransferKind::Move, &[&real.join("a.txt")], &alias, ConflictChoice::Replace));
        wait_terminal(&manager, id);
        assert_eq!(fs::read_to_string(real.join("a.txt")).unwrap(), "alpha");

        let id = manager.enqueue(spec(TransferKind::Copy, &[&real.join("folder")], &inner_alias, ConflictChoice::Replace));
        let job = wait_terminal(&manager, id);
        assert!(matches!(job.state, TransferState::Failed(_)), "{:?}", job.state);
        assert!(!real.join("folder/folder").exists());
    }

    #[test]
    fn replaced_items_go_to_trash_and_are_not_undone_as_new() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("src");
        let dest = dir.path().join("dest");
        fs::create_dir_all(&src).unwrap();
        fs::create_dir_all(dest.join("b")).unwrap();
        fs::write(src.join("a"), "new").unwrap();
        fs::write(src.join("b"), "file").unwrap();
        fs::write(dest.join("a"), "old").unwrap();
        fs::write(dest.join("b/keep.txt"), "keep").unwrap();

        let trash = TrashStore::new(dir.path().join("Trash"));
        let manager = TransferManager::with_trash(trash.clone());
        let id = manager.enqueue(spec(TransferKind::Copy, &[&src.join("a"), &src.join("b")], &dest, ConflictChoice::Replace));
        let job = wait_terminal(&manager, id);
        assert_eq!(job.state, TransferState::Completed, "{:?}", job.errors);
        assert!(manager.take_undo(id).is_none());

        let items = trash.list();
        assert_eq!(items.len(), 2);
        for item in items {
            trash.restore(&item.id).unwrap();
        }
        // The originals come back beside the replacements under numbered names.
        assert_eq!(fs::read_dir(&dest).unwrap().count(), 4);
    }

    #[test]
    fn keep_both_protects_a_file_that_appears_after_queueing() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("a.txt");
        let dest = dir.path().join("dest");
        fs::create_dir_all(&dest).unwrap();
        fs::write(&src, "new").unwrap();

        let manager = TransferManager::new();
        let id = manager.enqueue_paused(spec(TransferKind::Copy, &[&src], &dest, ConflictChoice::KeepBoth));
        fs::write(dest.join("a.txt"), "late").unwrap();
        manager.resume(id);
        let job = wait_terminal(&manager, id);
        assert_eq!(job.state, TransferState::Completed, "{:?}", job.errors);
        assert_eq!(fs::read_to_string(dest.join("a.txt")).unwrap(), "late");
        assert_eq!(fs::read_dir(&dest).unwrap().count(), 2);
    }

    #[test]
    fn clear_finished_keeps_active_jobs() {
        let manager = TransferManager::new();
        assert_eq!(manager.active_count(), 0);
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("a"), "a").unwrap();
        let dest = dir.path().join("dest");
        fs::create_dir_all(&dest).unwrap();
        let id = manager.enqueue(spec(TransferKind::Copy, &[&dir.path().join("a")], &dest, ConflictChoice::Replace));
        wait_terminal(&manager, id);
        assert_eq!(manager.jobs().len(), 1);
        manager.clear_finished();
        assert!(manager.jobs().is_empty());
    }
}
