//! Plain data types shared by the FileZ Manager GUI.

use serde::{Deserialize, Serialize};
use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::mpsc::Receiver;
use std::sync::Arc;
use filez_core::archive::ArchiveEntry;
use filez_core::batch_rename::RenameOptions;
use filez_core::model::{self, FileEntry};
use filez_core::model::{SortKey, SortSpec};
use filez_core::ops::{ConflictChoice, ConflictInfo, TransferKind};
use filez_core::prefs::{Prefs, ViewMode};
use filez_core::search::{SearchQuery, SearchDoc};
use filez_core::trash::TrashItem;
use filez_core::util;

// ---------------------------------------------------------------------------
// Actions
// ---------------------------------------------------------------------------

/// Every user-visible command funnels through this enum so menus, shortcuts,
/// the command palette and context menus all share one implementation.
#[derive(Clone, Debug, PartialEq)]
pub enum Action {
    // Navigation & tabs
    GoTo(PathBuf),
    GoToInNewTab(PathBuf),
    Back,
    Forward,
    Up,
    Home,
    Refresh,
    RevealPath(PathBuf),
    OpenPath(PathBuf),
    OpenWith(PathBuf),
    OpenWithDefault(PathBuf),
    OpenPathNewTab(PathBuf),
    OpenTerminal,
    OpenTerminalIn(PathBuf),
    OpenEditor,
    NewTab,
    NextTab,
    PrevTab,
    CloseTab,
    MoveTab(usize, usize),
    // Selection & view
    SelectAll,
    ClearSelection,
    InvertSelection,
    View(ViewMode),
    SortBy(SortKey),
    ToggleSortDir,
    ToggleHidden,
    ToggleFolderSizes,
    ToggleGit,
    ToggleVerify,
    ToggleDual,
    ToggleInspector,
    ToggleSidebar,
    SetIconSize(u32),
    ZoomIn,
    ZoomOut,
    ZoomReset,
    ResetFolderView,
    ToggleFavorite,
    // File operations
    OpenCursor,
    QuickLook,
    QuickLookPath(PathBuf),
    CopySelection,
    CutSelection,
    Paste,
    DuplicateSelection,
    TrashSelection,
    DeletePermanently,
    RenameSelection,
    RenamePath(PathBuf),
    BatchRename,
    NewFolder,
    NewFile,
    Compress,
    ExtractArchive,
    ExtractHere(PathBuf),
    CopyPath,
    CopyName,
    Undo,
    // Search & tools
    FocusSearch,
    ClearSearch,
    ToggleSearchScope,
    SaveCurrentSearch,
    ApplySavedSearch(String),
    DeleteSavedSearch(String),
    RebuildIndex,
    CancelIndexScan,
    FindDuplicates,
    OpenAsArchive(PathBuf),
    // Windows & overlays
    OpenPalette,
    OpenSettings,
    OpenShortcuts,
    OpenQueue,
    OpenHistory,
    OpenTrash,
    CloseOverlay,
    SetTheme(String),
    ReloadThemes,
    SaveWorkspace,
    OpenWorkspace(usize),
    DeleteWorkspace(usize),
    ClearHistory,
    ClearThumbs,
    ClearRecentFolders,
    Quit,
    // Scoped to a specific pane
    InPane(usize, Box<Action>),
}

impl Action {
    pub fn in_pane(self, pane: usize) -> Action {
        Action::InPane(pane, Box::new(self))
    }
}

// ---------------------------------------------------------------------------
// Tabs & panes
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, Default)]
pub struct ClickMods {
    pub ctrl: bool,
    pub shift: bool,
}

pub struct SearchTab {
    pub raw: String,
    pub query: SearchQuery,
    pub scope_here: bool,
    pub total_size: u64,
    pub last_docs: usize,
    pub dirty_at: Option<f64>,
    pub last_refresh: f64,
    pub searching: bool,
    pub sort: Option<SortSpec>,
}

impl SearchTab {
    pub fn new(raw: &str) -> Self {
        Self {
            raw: raw.to_string(),
            query: SearchQuery::parse(raw),
            scope_here: false,
            total_size: 0,
            last_docs: 0,
            dirty_at: None,
            last_refresh: 0.0,
            searching: false,
            sort: None,
        }
    }
}

pub struct Tab {
    pub id: u64,
    pub cwd: PathBuf,
    /// Visible entries: folder contents, or search results while `search` is set.
    pub entries: Vec<FileEntry>,
    pub selection: BTreeSet<PathBuf>,
    pub cursor: Option<usize>,
    pub anchor: Option<usize>,
    pub scroll_to: Option<usize>,
    pub history: Vec<PathBuf>,
    pub history_pos: usize,
    pub search: Option<SearchTab>,
    pub error: Option<String>,
    pub typeahead: String,
    pub typeahead_at: f64,
    pub last_cols: usize,
    pub preview_dir: Option<(PathBuf, Vec<String>)>,
    /// Sidebar color-tag view applied to this tab only.
    pub tag_filter: Option<String>,
}

impl Tab {
    pub fn new(id: u64, cwd: &Path) -> Self {
        Self {
            id,
            cwd: cwd.to_path_buf(),
            entries: Vec::new(),
            selection: BTreeSet::new(),
            cursor: None,
            anchor: None,
            scroll_to: None,
            history: vec![cwd.to_path_buf()],
            history_pos: 0,
            search: None,
            error: None,
            typeahead: String::new(),
            typeahead_at: -100.0,
            last_cols: 1,
            preview_dir: None,
            tag_filter: None,
        }
    }

    /// Keep only entries matching this tab's active color-tag filter, preserving
    /// selection and cursor only where the matching entries still exist.
    pub fn apply_tag_filter(&mut self, prefs: &Prefs) {
        let Some(tag) = self.tag_filter.as_deref() else { return };
        let prev_sel = self.selection.clone();
        let prev_cursor = self.cursor.and_then(|i| self.entries.get(i)).map(|e| e.path.clone());
        self.entries.retain(|entry| prefs.color_tag(&entry.path) == Some(tag));
        self.selection = self.entries.iter().filter(|e| prev_sel.contains(&e.path)).map(|e| e.path.clone()).collect();
        self.cursor = prev_cursor
            .and_then(|p| self.entries.iter().position(|e| e.path == p))
            .or(if self.entries.is_empty() { None } else { Some(0) });
        self.anchor = self.cursor;
        self.scroll_to = self.cursor;
    }

    pub fn title(&self) -> String {
        if let Some(s) = &self.search {
            let q = s.raw.trim();
            let mut short: String = q.chars().take(22).collect();
            if q.chars().count() > 22 {
                short.push('…');
            }
            if short.is_empty() {
                "Search".into()
            } else {
                format!("Search · {short}")
            }
        } else if let Some(tag) = &self.tag_filter {
            format!("Tag · {tag}")
        } else {
            let shown = util::display_path(&self.cwd);
            if shown.is_empty() {
                "/".into()
            } else if shown.chars().count() > 26 {
                util::shorten_path(&shown, 26)
            } else {
                shown
            }
        }
    }

    pub fn cursor_entry(&self) -> Option<&FileEntry> {
        self.cursor.and_then(|i| self.entries.get(i))
    }

    /// The item shown in the inspector / quick look: cursor if available,
    /// otherwise the first selected entry.
    pub fn primary(&self) -> Option<&FileEntry> {
        self.cursor_entry().or_else(|| self.entries.iter().find(|e| self.selection.contains(&e.path)))
    }

    pub fn selected_entries(&self) -> Vec<&FileEntry> {
        self.entries.iter().filter(|e| self.selection.contains(&e.path)).collect()
    }

    /// Paths an action should operate on: the selection, or the cursor when
    /// nothing is selected (so keyboard-first users never have to click).
    pub fn target_entries(&self) -> Vec<&FileEntry> {
        let selected = self.selected_entries();
        if !selected.is_empty() {
            return selected;
        }
        self.cursor_entry().into_iter().collect()
    }

    pub fn target_paths(&self) -> Vec<PathBuf> {
        self.target_entries().into_iter().map(|e| e.path.clone()).collect()
    }

    pub fn is_selected(&self, path: &Path) -> bool {
        self.selection.contains(path)
    }

    pub fn select_only(&mut self, idx: usize) {
        self.selection.clear();
        if let Some(e) = self.entries.get(idx) {
            self.selection.insert(e.path.clone());
        }
        self.cursor = Some(idx);
        self.anchor = Some(idx);
    }

    pub fn select_range(&mut self, a: usize, b: usize) {
        if self.entries.is_empty() {
            return;
        }
        let (lo, hi) = if a <= b { (a, b) } else { (b, a) };
        let hi = hi.min(self.entries.len() - 1);
        self.selection = self.entries[lo..=hi].iter().map(|e| e.path.clone()).collect();
    }

    /// Apply a mouse click on entry `idx` with modifier keys.
    pub fn click_select(&mut self, idx: usize, mods: ClickMods) {
        if idx >= self.entries.len() {
            return;
        }
        if mods.shift {
            let anchor = self.anchor.unwrap_or(idx).min(self.entries.len() - 1);
            self.select_range(anchor, idx);
            self.cursor = Some(idx);
        } else if mods.ctrl {
            let path = self.entries[idx].path.clone();
            if !self.selection.remove(&path) {
                self.selection.insert(path);
            }
            self.cursor = Some(idx);
            self.anchor = Some(idx);
        } else {
            self.select_only(idx);
        }
    }

    /// Move the keyboard cursor. Plain moves select; shift extends; ctrl only
    /// moves the cursor (used for quick look / inspector browsing).
    pub fn move_cursor(&mut self, target: Option<usize>, shift: bool, ctrl: bool) {
        let Some(next) = target else { return };
        if next >= self.entries.len() {
            return;
        }
        if shift {
            let anchor = self.anchor.unwrap_or_else(|| self.cursor.unwrap_or(next)).min(self.entries.len() - 1);
            self.select_range(anchor, next);
            self.cursor = Some(next);
            self.scroll_to = Some(next);
        } else if ctrl {
            self.cursor = Some(next);
            self.scroll_to = Some(next);
        } else {
            self.select_only(next);
            self.scroll_to = Some(next);
        }
    }

    pub fn select_path(&mut self, path: &Path) {
        if let Some(idx) = self.entries.iter().position(|e| e.path == path) {
            self.select_only(idx);
            self.scroll_to = Some(idx);
        }
    }

    /// Feed type-ahead characters; returns true when the buffer changed.
    pub fn typeahead_push(&mut self, text: &str, now: f64) {
        if now - self.typeahead_at > 0.9 {
            self.typeahead.clear();
        }
        self.typeahead_at = now;
        for ch in text.chars() {
            if ch.is_control() {
                continue;
            }
            self.typeahead.push(ch);
        }
        if self.typeahead.is_empty() {
            return;
        }
        let needle = self.typeahead.to_lowercase();
        let start = self.cursor.map(|c| c + 1).unwrap_or(0);
        let n = self.entries.len();
        let mut hit = None;
        for step in 0..n {
            let i = (start + step) % n;
            if self.entries[i].name.to_lowercase().starts_with(&needle) {
                hit = Some(i);
                break;
            }
        }
        if hit.is_none() {
            hit = self.entries.iter().position(|e| e.name.to_lowercase().starts_with(&needle));
        }
        if let Some(i) = hit {
            self.select_only(i);
            self.scroll_to = Some(i);
        }
    }

    pub fn typeahead_clear(&mut self) {
        self.typeahead.clear();
        self.typeahead_at = -100.0;
    }
}

pub struct Pane {
    pub tabs: Vec<Tab>,
    pub active: usize,
}

impl Pane {
    pub fn placeholder() -> Self {
        Self { tabs: Vec::new(), active: 0 }
    }

    pub fn tab(&self) -> &Tab {
        &self.tabs[self.active.min(self.tabs.len().saturating_sub(1))]
    }

    pub fn tab_mut(&mut self) -> &mut Tab {
        let idx = self.active.min(self.tabs.len().saturating_sub(1));
        &mut self.tabs[idx]
    }

    pub fn has_tabs(&self) -> bool {
        !self.tabs.is_empty()
    }
}

/// Load and sort the folder listing for `tab`, preserving selection and cursor
/// where entries still exist. Does nothing while the tab is showing search results.
pub fn load_folder(tab: &mut Tab, show_hidden: bool, sort: &SortSpec, dir_sizes: &HashMap<PathBuf, u64>) {
    let prev_sel = tab.selection.clone();
    let prev_cursor = tab.cursor.and_then(|i| tab.entries.get(i)).map(|e| e.path.clone());
    let prev_scroll = tab.scroll_to;
    match model::list_dir_visible(&tab.cwd, show_hidden) {
        Ok(mut list) => {
            model::sort_entries(&mut list, sort, dir_sizes);
            tab.entries = list;
            tab.error = None;
        }
        Err(err) => {
            tab.entries.clear();
            tab.error = Some(format!("Can’t open this folder: {err}"));
        }
    }
    tab.selection = tab.entries.iter().filter(|e| prev_sel.contains(&e.path)).map(|e| e.path.clone()).collect();
    tab.cursor = prev_cursor
        .and_then(|p| tab.entries.iter().position(|e| e.path == p))
        .or(if tab.entries.is_empty() { None } else { Some(0) });
    tab.anchor = tab.cursor;
    tab.scroll_to = prev_scroll;
    tab.preview_dir = None;
}

/// Load tagged paths from all folders, keeping selection on surviving entries.
pub fn load_tagged(tab: &mut Tab, prefs: &Prefs, sort: &SortSpec, dir_sizes: &HashMap<PathBuf, u64>) {
    let Some(tag) = tab.tag_filter.as_deref() else { return };
    let prev_sel = tab.selection.clone();
    let prev_cursor = tab.cursor.and_then(|i| tab.entries.get(i)).map(|e| e.path.clone());
    let mut entries: Vec<_> = prefs.color_tags.iter()
        .filter(|(_, color)| color.as_str() == tag)
        .filter_map(|(path, _)| FileEntry::from_path(Path::new(path)).ok())
        .collect();
    model::sort_entries(&mut entries, sort, dir_sizes);
    tab.entries = entries;
    tab.error = None;
    tab.selection = tab.entries.iter().filter(|e| prev_sel.contains(&e.path)).map(|e| e.path.clone()).collect();
    tab.cursor = prev_cursor.and_then(|p| tab.entries.iter().position(|e| e.path == p))
        .or(if tab.entries.is_empty() { None } else { Some(0) });
    tab.anchor = tab.cursor;
    tab.scroll_to = tab.cursor;
    tab.preview_dir = None;
}

/// Re-sort the entries currently shown (folder listing or search results) while
/// keeping the cursor on the same path.
pub fn resort_entries(tab: &mut Tab, sort: &SortSpec, dir_sizes: &HashMap<PathBuf, u64>) {
    if sort.key == SortKey::Relevance {
        return;
    }
    let cursor_path = tab.cursor.and_then(|i| tab.entries.get(i)).map(|e| e.path.clone());
    model::sort_entries(&mut tab.entries, sort, dir_sizes);
    tab.cursor = cursor_path.and_then(|p| tab.entries.iter().position(|e| e.path == p));
    tab.anchor = tab.cursor;
}

pub fn docs_to_entries(docs: &[SearchDoc]) -> Vec<FileEntry> {
    docs.iter().map(FileEntry::from_doc).collect()
}

// ---------------------------------------------------------------------------
// Overlays
// ---------------------------------------------------------------------------

pub struct PaletteState {
    pub query: String,
    pub selected: usize,
    pub focus: bool,
    pub scroll_to: Option<usize>,
}

impl PaletteState {
    pub fn new() -> Self {
        Self { query: String::new(), selected: 0, focus: true, scroll_to: None }
    }
}

impl Default for PaletteState {
    fn default() -> Self {
        Self::new()
    }
}

pub struct QuickLookState {
    pub path: PathBuf,
}

pub struct TrashState {
    pub items: Vec<TrashItem>,
    pub selected: BTreeSet<String>,
}

pub struct BatchRenameState {
    pub paths: Vec<PathBuf>,
    pub options: RenameOptions,
    pub numbering_on: bool,
    pub focus_find: bool,
}

impl BatchRenameState {
    pub fn new(paths: Vec<PathBuf>) -> Self {
        let options = RenameOptions { numbering: None, ..Default::default() };
        Self { paths, options, numbering_on: false, focus_find: true }
    }
}

pub enum ArchivePreview {
    Text(String),
    Message(String),
}

pub struct ArchiveState {
    pub path: PathBuf,
    pub entries: Vec<ArchiveEntry>,
    pub error: Option<String>,
    pub selected: Option<usize>,
    pub preview: Option<(String, ArchivePreview)>,
    pub extracting: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum DupPhase {
    Idle,
    Running,
    Done,
}

pub enum DupMsg {
    Progress { scanned: usize, hashed: usize },
    Group(Vec<PathBuf>),
    Done,
}

pub struct DuplicatesState {
    pub root: PathBuf,
    pub phase: DupPhase,
    pub scanned: usize,
    pub hashed: usize,
    pub groups: Vec<Vec<PathBuf>>,
    pub selected: BTreeSet<PathBuf>,
    pub cancel: Arc<AtomicBool>,
    pub rx: Option<Receiver<DupMsg>>,
    pub error: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum SettingsTab {
    #[default]
    Appearance,
    FoldersViews,
    DefaultApps,
    Workspaces,
    CloudAccounts,
    StorageMaintenance,
    AboutUpdates,
}

impl SettingsTab {
    pub const ALL: [SettingsTab; 7] = [
        SettingsTab::Appearance,
        SettingsTab::FoldersViews,
        SettingsTab::DefaultApps,
        SettingsTab::Workspaces,
        SettingsTab::CloudAccounts,
        SettingsTab::StorageMaintenance,
        SettingsTab::AboutUpdates,
    ];

    pub fn label(self) -> &'static str {
        match self {
            SettingsTab::Appearance => "Appearance",
            SettingsTab::FoldersViews => "Folders & Views",
            SettingsTab::DefaultApps => "Default Apps",
            SettingsTab::Workspaces => "Workspaces",
            SettingsTab::CloudAccounts => "Cloud Accounts",
            SettingsTab::StorageMaintenance => "Storage & Maintenance",
            SettingsTab::AboutUpdates => "About & Updates",
        }
    }

    pub fn description(self) -> &'static str {
        match self {
            SettingsTab::Appearance => "Theme, colour mode and text size.",
            SettingsTab::FoldersViews => "Default layout, sorting and file-list behavior.",
            SettingsTab::DefaultApps => "Choose which applications open each file format.",
            SettingsTab::Workspaces => "Save and restore open tabs and pane layouts.",
            SettingsTab::CloudAccounts => "Mount and manage rclone remotes.",
            SettingsTab::StorageMaintenance => "Caches, history, search index and file tools.",
            SettingsTab::AboutUpdates => "Version information and release checks.",
        }
    }
}

pub struct OpenWithState {
    pub path: PathBuf,
    pub apps: Vec<filez_core::desktop_apps::DesktopApp>,
    pub search: String,
    pub selected: Option<usize>,
    pub error: Option<String>,
}

impl OpenWithState {
    pub fn new(path: PathBuf) -> Self {
        let mime = filez_core::desktop_apps::file_mime(&path);
        let mut apps = filez_core::desktop_apps::installed();
        if let Some(mime) = mime {
            apps.sort_by_key(|app| !app.mime_types.contains(&mime));
        }
        Self { path, apps, search: String::new(), selected: None, error: None }
    }
}

pub enum Overlay {
    OpenWith(OpenWithState),
    Palette(PaletteState),
    Settings(SettingsTab),
    Shortcuts,
    Queue,
    History,
    Trash(TrashState),
    BatchRename(BatchRenameState),
    Archive(ArchiveState),
    Duplicates(DuplicatesState),
    QuickLook(QuickLookState),
}

impl Overlay {
    pub fn is_quick_look(&self) -> bool {
        matches!(self, Overlay::QuickLook(_))
    }
}

// ---------------------------------------------------------------------------
// Modal dialogs
// ---------------------------------------------------------------------------

pub enum ConfirmAction {
    DeletePaths(Vec<PathBuf>),
    EmptyTrash,
    PurgeTrash(String),
    PurgeTrashMany(Vec<String>),
    CleanDirs(Vec<PathBuf>),
    ClearHistory,
}

pub struct ConfirmDialog {
    pub title: String,
    pub message: String,
    pub confirm_label: String,
    pub danger: bool,
    pub action: ConfirmAction,
}

pub struct SingleRename {
    pub path: PathBuf,
    pub name: String,
    pub error: Option<String>,
    pub focus: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum NewKind {
    Folder,
    File,
}

pub struct NewItemDialog {
    pub kind: NewKind,
    pub name: String,
    pub error: Option<String>,
    pub focus: bool,
}

impl NewItemDialog {
    pub fn new(kind: NewKind) -> Self {
        let name = match kind {
            NewKind::Folder => "untitled folder".into(),
            NewKind::File => "untitled.txt".into(),
        };
        Self { kind, name, error: None, focus: true }
    }
}

pub struct CompressDialog {
    pub sources: Vec<PathBuf>,
    pub name: String,
    pub error: Option<String>,
    pub focus: bool,
}

pub struct ConflictDialog {
    pub sources: Vec<PathBuf>,
    pub dest_dir: PathBuf,
    pub kind: TransferKind,
    pub verify: bool,
    pub conflicts: Vec<ConflictInfo>,
    pub note: String,
    /// True when the transfer came from a Cut so the clipboard clears once queued.
    pub from_cut: bool,
}

pub struct SaveSearchDialog {
    pub name: String,
    pub query: String,
    pub error: Option<String>,
    pub focus: bool,
}

pub struct DropMenu {
    pub sources: Vec<PathBuf>,
    pub destination: PathBuf,
    pub position: egui::Pos2,
}

#[derive(Clone, Debug)]
pub struct InternalDragPayload {
    pub sources: Vec<PathBuf>,
    pub preview: FileEntry,
}

pub enum BgResult {
    Compress { dest: PathBuf, result: Result<PathBuf, String> },
    Extract { archive: PathBuf, result: Result<Vec<PathBuf>, String> },
    UpdateCheck { result: Result<Option<filez_core::updater::UpdateInfo>, String> },
    UpdateDownload { result: Result<PathBuf, String> },
}

pub struct PendingTransfer {
    pub kind: TransferKind,
    pub sources: Vec<PathBuf>,
    pub dest_dir: PathBuf,
    pub verify: bool,
    pub conflict: Option<ConflictChoice>,
}

// ---------------------------------------------------------------------------
// Toasts & previews
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ToastKind {
    Info,
    Success,
    Error,
}

pub struct Toast {
    pub text: String,
    pub kind: ToastKind,
    pub expires: f64,
}

// ---------------------------------------------------------------------------
// Preview cache
// ---------------------------------------------------------------------------

use filez_core::preview::{Language, Token};

#[derive(Clone, PartialEq, Eq)]
pub struct PreviewKey {
    pub path: PathBuf,
    pub size: u64,
    pub modified: Option<u64>,
}

pub enum PreviewData {
    None,
    Text {
        lines: Vec<Vec<Token>>,
        language: Language,
        lossy: bool,
        truncated: bool,
        wrap: bool,
    },
    Markdown {
        blocks: Vec<MdBlock>,
        truncated: bool,
    },
    Image {
        width: u32,
        height: u32,
    },
    Csv {
        rows: Vec<Vec<String>>,
        delimiter: char,
        truncated: bool,
    },
    Archive {
        entries: Vec<ArchiveEntry>,
        error: Option<String>,
    },
    Json {
        pretty: String,
        truncated: bool,
    },
    Unsupported {
        title: String,
        detail: String,
    },
    Error(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MdKind {
    Heading(usize),
    Paragraph,
    Bullet(usize),
    Numbered(usize),
    Code,
    Quote,
    Rule,
}

#[derive(Clone, Debug)]
pub struct MdBlock {
    pub kind: MdKind,
    pub text: String,
}

// ---------------------------------------------------------------------------
// Session persistence
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct SessionState {
    #[serde(default)]
    pub left_tabs: Vec<PathBuf>,
    #[serde(default)]
    pub left_active: usize,
    #[serde(default)]
    pub right_tabs: Vec<PathBuf>,
    #[serde(default)]
    pub right_active: usize,
    #[serde(default)]
    pub dual_pane: bool,
    #[serde(default)]
    pub active_pane: usize,
}

// ---------------------------------------------------------------------------
// Command descriptions for the palette
// ---------------------------------------------------------------------------

pub struct CommandDef {
    pub action: Action,
    pub title: &'static str,
    pub category: &'static str,
    pub hint: String,
}

pub fn primary_mod() -> &'static str {
    if cfg!(target_os = "macos") {
        "⌘"
    } else {
        "Ctrl"
    }
}

/// All commands shown in the command palette (order is also tie-break order).
pub fn command_defs() -> Vec<CommandDef> {
    let m = primary_mod();
    let mut v: Vec<CommandDef> = Vec::new();
    {
        let mut add = |action: Action, title: &'static str, category: &'static str, hint: String| {
            v.push(CommandDef { action, title, category, hint });
        };
        add(Action::OpenCursor, "Open Selected", "File", "Enter".into());
        add(Action::QuickLook, "Quick Look", "File", "Space".into());
        add(Action::CopySelection, "Copy", "Edit", format!("{m}+C"));
        add(Action::CutSelection, "Cut", "Edit", format!("{m}+X"));
        add(Action::Paste, "Paste", "Edit", format!("{m}+V"));
        add(Action::DuplicateSelection, "Duplicate", "Edit", format!("{m}+D"));
        add(Action::CopyPath, "Copy Path", "Edit", format!("{m}+Shift+C"));
        add(Action::CopyName, "Copy Name", "Edit", String::new());
        add(Action::RenameSelection, "Rename…", "Edit", "F2".into());
        add(Action::BatchRename, "Batch Rename…", "Edit", "Shift+F2".into());
        add(Action::NewFolder, "New Folder", "File", format!("{m}+Shift+N"));
        add(Action::NewFile, "New File", "File", String::new());
        add(Action::Compress, "Compress to ZIP…", "File", String::new());
        add(Action::ExtractArchive, "Extract Archive…", "File", String::new());
        add(Action::TrashSelection, "Move to Trash", "File", "Delete".into());
        add(Action::DeletePermanently, "Delete Permanently…", "File", "Shift+Delete".into());
        add(Action::Undo, "Undo Last Operation", "Edit", format!("{m}+Z"));
        add(Action::Back, "Back", "Navigate", "Alt+Left".into());
        add(Action::Forward, "Forward", "Navigate", "Alt+Right".into());
        add(Action::Up, "Enclosing Folder", "Navigate", "Alt+Up".into());
        add(Action::Home, "Home", "Navigate", String::new());
        add(Action::Refresh, "Refresh", "Navigate", "F5".into());
        add(Action::OpenTerminal, "Open Terminal Here", "Navigate", String::new());
        add(Action::OpenEditor, "Open in Editor", "File", String::new());
        add(Action::FocusSearch, "Search", "Navigate", format!("{m}+F"));
        add(Action::ClearSearch, "Clear Search", "Navigate", String::new());
        add(Action::ToggleFavorite, "Toggle Favorite", "Navigate", format!("{m}+Shift+F"));
        add(Action::NewTab, "New Tab", "Navigate", format!("{m}+T"));
        add(Action::CloseTab, "Close Tab", "Navigate", format!("{m}+W"));
        add(Action::NextTab, "Next Tab", "Navigate", format!("{m}+Tab"));
        add(Action::PrevTab, "Previous Tab", "Navigate", format!("{m}+Shift+Tab"));
        add(Action::ToggleDual, "Toggle Dual Pane", "View", format!("{m}+\\"));
        add(Action::ToggleInspector, "Toggle Inspector", "View", format!("{m}+I"));
        add(Action::ToggleSidebar, "Toggle Sidebar", "View", String::new());
        add(Action::ToggleHidden, "Toggle Hidden Files", "View", format!("{m}+H"));
        add(Action::ToggleFolderSizes, "Toggle Folder Sizes", "View", format!("{m}+Shift+S"));
        add(Action::ToggleGit, "Toggle Git Badges", "View", String::new());
        add(Action::ResetFolderView, "Reset This Folder’s View", "View", String::new());
        add(Action::View(ViewMode::Icons), "View as Icons", "View", format!("{m}+1"));
        add(Action::View(ViewMode::List), "View as List", "View", format!("{m}+2"));
        add(Action::View(ViewMode::Columns), "View as Columns", "View", format!("{m}+3"));
        add(Action::View(ViewMode::Gallery), "View as Gallery", "View", format!("{m}+4"));
        add(Action::View(ViewMode::DiskUsage), "View Disk Usage", "View", format!("{m}+5"));
        add(Action::SortBy(SortKey::Name), "Sort by Name", "View", String::new());
        add(Action::SortBy(SortKey::Size), "Sort by Size", "View", String::new());
        add(Action::SortBy(SortKey::Kind), "Sort by Kind", "View", String::new());
        add(Action::SortBy(SortKey::Modified), "Sort by Date Modified", "View", String::new());
        add(Action::SortBy(SortKey::Extension), "Sort by Extension", "View", String::new());
        add(Action::ToggleSortDir, "Reverse Sort Order", "View", String::new());
        add(Action::ZoomIn, "Larger Icons / Text", "View", format!("{m}+="));
        add(Action::ZoomOut, "Smaller Icons / Text", "View", format!("{m}+-"));
        add(Action::ZoomReset, "Reset Zoom", "View", format!("{m}+0"));
        add(Action::SelectAll, "Select All", "Edit", format!("{m}+A"));
        add(Action::ClearSelection, "Deselect All", "Edit", String::new());
        add(Action::InvertSelection, "Invert Selection", "Edit", format!("{m}+Shift+A"));
        add(Action::SaveCurrentSearch, "Save Current Search…", "Search", String::new());
        add(Action::SaveWorkspace, "Save Workspace by Name…", "Workspaces", String::new());
        add(Action::FindDuplicates, "Find Duplicate Files…", "Tools", String::new());
        add(Action::RebuildIndex, "Rebuild Search Index", "Search", String::new());
        add(Action::CancelIndexScan, "Stop Index Scan", "Search", String::new());
        add(Action::OpenHistory, "Operation History", "Window", String::new());
        add(Action::OpenQueue, "Transfer Queue", "Window", String::new());
        add(Action::OpenTrash, "Trash", "Window", String::new());
        add(Action::OpenShortcuts, "Keyboard Shortcuts", "Window", "F1".into());
        add(Action::OpenSettings, "Settings", "Window", format!("{m}+,"));
        add(Action::ClearHistory, "Clear Operation History", "Tools", String::new());
        add(Action::ClearThumbs, "Clear Thumbnail Cache", "Tools", String::new());
        add(Action::ClearRecentFolders, "Clear Recent Folders", "Tools", String::new());
    }
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tag_view_includes_other_folders_and_restores_folder_listing() {
        let dir = tempfile::tempdir().unwrap();
        let other_dir = dir.path().join("other");
        std::fs::create_dir(&other_dir).unwrap();
        let red = dir.path().join("red.txt");
        let remote_red = other_dir.join("red.txt");
        let plain = dir.path().join("plain.txt");
        let blue = other_dir.join("blue.txt");
        for path in [&red, &remote_red, &plain, &blue] {
            std::fs::write(path, "contents").unwrap();
        }

        let mut prefs = Prefs::default();
        prefs.set_color_tag(&red, "red");
        prefs.set_color_tag(&remote_red, "red");
        prefs.set_color_tag(&blue, "blue");
        prefs.set_color_tag(&other_dir.join("missing.txt"), "red");
        let sort = SortSpec::default();
        let sizes = HashMap::new();
        let mut tab = Tab::new(1, dir.path());
        load_folder(&mut tab, true, &sort, &sizes);
        tab.selection.insert(plain.clone());
        tab.cursor = Some(tab.entries.iter().position(|e| e.path == plain).unwrap());

        tab.tag_filter = Some("red".into());
        load_tagged(&mut tab, &prefs, &sort, &sizes);
        assert_eq!(tab.entries.len(), 2);
        assert!(tab.entries.iter().any(|e| e.path == red));
        assert!(tab.entries.iter().any(|e| e.path == remote_red));
        assert!(tab.selection.is_empty());

        let other = Tab::new(2, dir.path());
        assert!(other.tag_filter.is_none());
        prefs.set_color_tag(&red, "none");
        load_tagged(&mut tab, &prefs, &sort, &sizes);
        assert_eq!(tab.entries.len(), 1);
        assert_eq!(tab.entries[0].path, remote_red);

        tab.tag_filter = None;
        load_folder(&mut tab, true, &sort, &sizes);
        assert!(tab.entries.iter().any(|e| e.path == plain));
        assert!(!tab.entries.iter().any(|e| e.path == remote_red));
    }
}
