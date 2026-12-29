//! Application state, background workers, action dispatch and keyboard
//! handling for the FileZ Manager desktop UI.

use std::collections::{BTreeSet, HashMap, HashSet, VecDeque};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant, UNIX_EPOCH};

use eframe::egui::{self, Context, Key, Modifiers, Theme};
use filez_core::archive::{self, ArchiveFormat};
use filez_core::batch_rename::{self};
use filez_core::fs_ops;
use filez_core::git::{self, GitInfo};
use filez_core::history::{OperationLog, TrashRef, UndoAction};
use filez_core::model::{self, FileEntry, SortKey, SortSpec};
use filez_core::ops::{
    self, ConflictChoice, TransferKind, TransferManager, TransferSpec, TransferState,
};
use filez_core::prefs::{AppPaths, FolderView, Prefs, ViewMode, Workspace};
use filez_core::preview;
use filez_core::search::{IndexState, SearchDoc, SearchIndex, SearchQuery};
use filez_core::sizes;
use filez_core::theme::{self, ThemeDefinition, ThemePalette};
use filez_core::trash::TrashStore;
use filez_core::treemap::{self, DiskNode, DiskScanOptions};
use filez_core::util;

use crate::panels;
use crate::preview_ui;
use crate::state::*;
use crate::theme_map;
use crate::thumbs::ThumbCache;
use crate::system_icons::SystemIcons;
use crate::overlays;
use crate::views;

#[derive(Clone, Debug, Default)]
pub struct LaunchOptions {
    pub path: Option<PathBuf>,
    pub search: Option<String>,
    pub rebuild_index: bool,
    pub view: Option<ViewMode>,
}

#[derive(Clone, Debug)]
pub enum Clip {
    Copy(Vec<PathBuf>),
    Cut(Vec<PathBuf>),
}

pub struct TreemapState {
    pub root: PathBuf,
    pub node: Option<DiskNode>,
    /// Indices into `node.children` describing the zoomed-in path.
    pub zoom: Vec<usize>,
    pub scanning: bool,
    pub cancel: Arc<AtomicBool>,
    pub rx: Option<Receiver<DiskNode>>,
    pub selected: Option<usize>,
}

impl TreemapState {
    pub fn idle() -> Self {
        Self {
            root: PathBuf::new(),
            node: None,
            zoom: Vec::new(),
            scanning: false,
            cancel: Arc::new(AtomicBool::new(false)),
            rx: None,
            selected: None,
        }
    }

    pub fn current(&self) -> Option<&DiskNode> {
        let mut node = self.node.as_ref()?;
        for &i in &self.zoom {
            node = node.children.get(i)?;
        }
        Some(node)
    }
}

/// Cached path, timestamp, and optional Git status badge for the inspector.
pub type GitDetail = (PathBuf, f64, Option<(GitInfo, char)>);

pub struct FilezApp {
    pub paths: AppPaths,
    pub prefs: Prefs,
    pub(crate) default_apps: crate::default_apps::DefaultAppsState,
    pub catalog: Vec<ThemeDefinition>,
    pub palette: ThemePalette,
    pub dark: bool,
    pub system_dark: bool,
    theme_sig: Option<(String, bool, i32, usize)>,

    pub log: OperationLog,
    pub trash: TrashStore,
    pub transfers: TransferManager,
    pub index: SearchIndex,
    pub panes: [Pane; 2],
    pub active_pane: usize,
    pub dual: bool,
    pub inspector_open: bool,
    pub sidebar_open: bool,
    pub clipboard: Option<Clip>,
    pub thumbs: ThumbCache,
    pub system_icons: SystemIcons,
    default_app_cache: HashMap<PathBuf, (Instant, Option<filez_core::desktop_apps::DesktopApp>)>,

    pub places: Vec<fs_ops::Place>,
    pub volumes: Vec<fs_ops::Volume>,
    pub network_locations: Vec<fs_ops::NetworkLocation>,
    pub cloud_mounts: filez_core::cloud::RcloneMountManager,
    pub update_status: Option<Result<Option<filez_core::updater::UpdateInfo>, String>>,
    pub update_downloading: bool,
    pub lasso: Option<(usize, usize, egui::Pos2, egui::Pos2)>,

    // Sizes
    pub dir_sizes: HashMap<PathBuf, u64>,
    pub size_inflight: HashSet<PathBuf>,
    size_tx: Sender<Vec<PathBuf>>,
    size_rx: Receiver<(PathBuf, Option<u64>)>,

    // Git
    pub git_cache: HashMap<PathBuf, (f64, GitInfo)>,
    pub git_detail: Option<GitDetail>,
    pub project_cache: Option<(PathBuf, Option<preview::ProjectInfo>)>,

    // Previews
    pub preview: Option<(PreviewKey, PreviewData)>,

    // Search
    pub search_input: String,
    pub search_focus: bool,
    pub(crate) search_dirty_at: Option<f64>,
    search_gen_seen: u64,
    index_reported: Option<u64>,
    pub index_building_at: Option<f64>,

    // Inline location bar
    pub location_edit: Option<String>,
    pub location_focus: bool,

    // Directory listing for Miller columns
    pub columns_cache: HashMap<PathBuf, (f64, Vec<FileEntry>)>,

    // Treemap
    pub treemap: TreemapState,

    // Overlays & dialogs
    pub overlay: Option<Overlay>,
    pub confirm: Option<ConfirmDialog>,
    pub rename: Option<SingleRename>,
    pub new_item: Option<NewItemDialog>,
    pub compress: Option<CompressDialog>,
    pub conflict: Option<ConflictDialog>,
    pub drop_menu: Option<DropMenu>,
    pub save_search: Option<SaveSearchDialog>,
    pub toasts: Vec<Toast>,

    // Background completions
    bg_tx: Sender<BgResult>,
    bg_rx: Receiver<BgResult>,

    // Filesystem watcher
    watcher: Option<notify::RecommendedWatcher>,
    watched_dir: Option<PathBuf>,
    watch_rx: Option<Receiver<Vec<PathBuf>>>,
    watch_dirty: HashSet<PathBuf>,
    watch_flush_at: Option<f64>,

    // Transfers polling
    job_states: HashMap<u64, TransferState>,

    // Misc
    pub pending_actions: VecDeque<Action>,
    pub commands: Vec<CommandDef>,
    pub palette_recent: Vec<(PathBuf, f64)>,
    pub start: Instant,
    pub frame_count: u64,
    pub window_title: String,
    pub persist_done: bool,
    pub focus_file_area: bool,
    pub renaming_inline: Option<(PathBuf, String)>,
    pub last_tab_sig: (usize, usize, u64),
}

impl FilezApp {
    pub fn new(cc: &eframe::CreationContext<'_>, options: LaunchOptions) -> Self {
        let ctx = &cc.egui_ctx;
        let paths = AppPaths::discover();
        let _ = fs::create_dir_all(&paths.config_dir);
        let _ = fs::create_dir_all(&paths.cache_dir);
        let _ = fs::create_dir_all(&paths.data_dir);

        let mut prefs = Prefs::load(&paths.prefs_file());
        if let Some(v) = options.view {
            prefs.view = v;
        }
        let catalog = theme::catalog(&paths.themes_dir());
        let system_dark = ctx
            .system_theme()
            .map(|t| t == Theme::Dark)
            .unwrap_or_else(|| ctx.style().visuals.dark_mode);
        let dark = prefs.appearance.is_dark(system_dark);
        let palette = theme::resolve(&prefs.theme, &catalog, dark);

        let log = OperationLog::load(&paths.history_file());
        let trash = TrashStore::default_store();
        let transfers = TransferManager::new();
        let index = SearchIndex::open(Some(paths.index_file()));

        let home = dirs::home_dir().unwrap_or_else(|| PathBuf::from("."));
        let mut select_after: Option<PathBuf> = None;
        let mut startup_error: Option<String> = None;

        let explicit_start: Option<PathBuf> = options.path.as_ref().map(|p| {
            let expanded = util::expand_tilde(&p.to_string_lossy());
            util::clean_path(&expanded)
        });

        // Session
        let session: Option<SessionState> = if options.path.is_none() && options.search.is_none() {
            fs::read_to_string(paths.session_file()).ok().and_then(|t| serde_json::from_str(&t).ok())
        } else {
            None
        };

        let mut left_tabs: Vec<PathBuf> = Vec::new();
        let mut right_tabs: Vec<PathBuf> = Vec::new();
        let mut left_active = 0usize;
        let mut right_active = 0usize;
        let mut session_dual = false;

        if let Some(p) = explicit_start.clone() {
            if p.is_dir() {
                left_tabs.push(p);
            } else if p.is_file() {
                select_after = Some(p.clone());
                left_tabs.push(p.parent().map(Path::to_path_buf).unwrap_or_else(|| home.clone()));
            } else {
                startup_error = Some(format!("Folder not found: {}", p.display()));
            }
        }
        if let Some(s) = session {
            if left_tabs.is_empty() {
                left_tabs = s.left_tabs.into_iter().filter(|p| p.is_dir()).take(8).collect();
                left_active = s.left_active;
            }
            right_tabs = s.right_tabs.into_iter().filter(|p| p.is_dir()).take(8).collect();
            right_active = s.right_active;
            session_dual = s.dual_pane;
        }
        let fallback = prefs.last_dir.clone().filter(|p| p.is_dir()).unwrap_or_else(|| home.clone());
        if left_tabs.is_empty() {
            left_tabs.push(fallback);
        }
        if right_tabs.is_empty() {
            right_tabs.push(home.clone());
        }

        let mut next_id = 1u64;
        let left_pane = Pane {
            active: left_active.min(left_tabs.len().saturating_sub(1)),
            tabs: left_tabs.iter().map(|d| { let id = next_id; next_id += 1; Tab::new(id, d) }).collect(),
        };
        let right_pane = Pane {
            active: right_active.min(right_tabs.len().saturating_sub(1)),
            tabs: right_tabs.iter().map(|d| { let id = next_id; next_id += 1; Tab::new(id, d) }).collect(),
        };

        // Background size measurement.
        let (size_tx, size_req_rx) = mpsc::channel::<Vec<PathBuf>>();
        let (size_res_tx, size_rx) = mpsc::channel::<(PathBuf, Option<u64>)>();
        let _ = thread::Builder::new().name("filez-sizes".into()).spawn(move || {
            while let Ok(batch) = size_req_rx.recv() {
                if batch.is_empty() {
                    continue;
                }
                let cancel = AtomicBool::new(false);
                let done = std::sync::Mutex::new(HashSet::<PathBuf>::new());
                sizes::compute_dir_sizes(&batch, &cancel, |dir, size| {
                    if let Ok(mut d) = done.lock() {
                        d.insert(dir.clone());
                    }
                    let _ = size_res_tx.send((dir, Some(size)));
                });
                let done = done.into_inner().unwrap_or_default();
                for dir in &batch {
                    if !done.contains(dir) {
                        let _ = size_res_tx.send((dir.clone(), None));
                    }
                }
            }
        });

        let (bg_tx, bg_rx) = mpsc::channel::<BgResult>();

        let dual = if options.path.is_some() || options.search.is_some() { prefs.dual_pane } else { prefs.dual_pane || session_dual };
        let mut app = Self {
            paths,
            prefs,
            default_apps: Default::default(),
            catalog,
            palette,
            dark,
            system_dark,
            theme_sig: None,
            log,
            trash,
            transfers,
            index,
            panes: [left_pane, right_pane],
            active_pane: 0,
            dual,
            inspector_open: true,
            sidebar_open: true,
            clipboard: None,
            thumbs: ThumbCache::new(),
            system_icons: SystemIcons::new(),
            default_app_cache: HashMap::new(),
            places: fs_ops::places(),
            volumes: fs_ops::volumes(),
            network_locations: fs_ops::network_locations(),
            cloud_mounts: filez_core::cloud::RcloneMountManager::default(),
            update_status: None,
            update_downloading: false,
            lasso: None,
            dir_sizes: HashMap::new(),
            size_inflight: HashSet::new(),
            size_tx,
            size_rx,
            git_cache: HashMap::new(),
            git_detail: None,
            project_cache: None,
            preview: None,
            search_input: String::new(),
            search_focus: false,
            search_dirty_at: None,
            search_gen_seen: 0,
            index_reported: None,
            index_building_at: None,
            location_edit: None,
            location_focus: false,
            columns_cache: HashMap::new(),
            treemap: TreemapState::idle(),
            overlay: None,
            confirm: None,
            rename: None,
            new_item: None,
            compress: None,
            conflict: None,
            drop_menu: None,
            save_search: None,
            toasts: Vec::new(),
            bg_tx,
            bg_rx,
            watcher: None,
            watched_dir: None,
            watch_rx: None,
            watch_dirty: HashSet::new(),
            watch_flush_at: None,
            job_states: HashMap::new(),
            pending_actions: VecDeque::new(),
            commands: command_defs(),
            palette_recent: Vec::new(),
            start: Instant::now(),
            frame_count: 0,
            window_title: String::new(),
            persist_done: false,
            focus_file_area: false,
            renaming_inline: None,
            last_tab_sig: (usize::MAX, usize::MAX, 0),
        };
        app.inspector_open = app.prefs.inspector_open;
        app.prefs.dual_pane = app.dual;

        // Load initial listings.
        for pane_idx in 0..2 {
            for tab_idx in 0..app.panes[pane_idx].tabs.len() {
                if let Some(p) = &select_after {
                    let tab = &mut app.panes[pane_idx].tabs[tab_idx];
                    if p.parent() == Some(tab.cwd.as_path()) {
                        tab.cwd = tab.cwd.clone();
                    }
                }
                app.refresh_tab(pane_idx, tab_idx, false);
            }
        }
        if let Some(p) = &select_after {
            let parent = p.parent().map(Path::to_path_buf).unwrap_or_default();
            for pane in &mut app.panes {
                for tab in pane.tabs.iter_mut() {
                    if tab.cwd == parent {
                        tab.select_path(p);
                    }
                }
            }
        }
        // Search deep link.
        if let Some(q) = &options.search {
            let q = q.trim().to_string();
            if !q.is_empty() {
                app.panes[0].tabs[0].search = Some(SearchTab::new(&q));
                app.panes[0].active = 0;
                app.search_input = q;
                app.run_search(0, 0);
                app.ensure_index_running();
            }
        }
        if options.rebuild_index {
            let roots = filez_core::search::default_roots();
            app.index.start_scan(roots);
            app.index_building_at = Some(app.now());
        }
        if app.index.status().state == IndexState::Ready {
            app.index_reported = app.index.status().last_built;
        }
        app.prefs.record_visit(&app.panes[0].tabs[0].cwd.clone());
        let _ = app.prefs.save(&app.paths.prefs_file());
        if let Some(err) = startup_error {
            app.push_toast(err, ToastKind::Error);
        }
        app.palette_recent = app.prefs.frecency.top(util::now_unix(), 400);
        app.apply_theme_if_needed(ctx);
        app
    }

    // -----------------------------------------------------------------------
    // Basics
    // -----------------------------------------------------------------------

    pub fn now(&self) -> f64 {
        self.start.elapsed().as_secs_f64()
    }

    pub fn push_toast(&mut self, text: impl Into<String>, kind: ToastKind) {
        let now = self.now();
        let ttl = match kind {
            ToastKind::Error => 6.5,
            ToastKind::Success => 4.0,
            ToastKind::Info => 3.2,
        };
        self.toasts.push(Toast { text: text.into(), kind, expires: now + ttl });
        if self.toasts.len() > 5 {
            let drop = self.toasts.len() - 5;
            self.toasts.drain(0..drop);
        }
    }

    pub fn act(&mut self, action: Action) {
        self.pending_actions.push_back(action);
    }

    pub fn active_tab(&self) -> &Tab {
        self.panes[self.active_pane].tab()
    }

    pub fn tab_at(&self, pane: usize, idx: usize) -> &Tab {
        let p = &self.panes[pane.min(1)];
        &p.tabs[idx.min(p.tabs.len().saturating_sub(1))]
    }

    pub fn active_pane(&self) -> usize {
        self.active_pane
    }

    pub fn apply_theme_if_needed(&mut self, ctx: &Context) {
        if let Some(t) = ctx.system_theme() {
            self.system_dark = t == Theme::Dark;
        }
        let dark = self.prefs.appearance.is_dark(self.system_dark);
        let sig = (self.prefs.theme.clone(), dark, (self.prefs.font_scale * 100.0).round() as i32, self.catalog.len());
        if self.theme_sig.as_ref() != Some(&sig) {
            let pal = theme::resolve(&self.prefs.theme, &self.catalog, dark);
            theme_map::apply(ctx, &pal, self.prefs.font_scale);
            self.palette = pal;
            self.dark = dark;
            self.theme_sig = Some(sig);
        }
    }

    pub fn save_prefs(&mut self) {
        self.prefs.dual_pane = self.dual;
        self.prefs.inspector_open = self.inspector_open;
        if let Err(err) = self.prefs.save(&self.paths.prefs_file()) {
            self.push_toast(format!("Couldn’t save preferences: {err}"), ToastKind::Error);
        }
    }

    pub fn persist(&mut self) {
        self.save_prefs();
        let mk = |pane: &Pane| pane.tabs.iter().map(|t| t.cwd.clone()).collect::<Vec<_>>();
        let session = SessionState {
            left_tabs: mk(&self.panes[0]),
            left_active: self.panes[0].active,
            right_tabs: mk(&self.panes[1]),
            right_active: self.panes[1].active,
            dual_pane: self.dual,
            active_pane: self.active_pane,
        };
        if let Ok(text) = serde_json::to_string_pretty(&session) {
            let _ = fs::write(self.paths.session_file(), text);
        }
        let _ = self.log.save();
        self.persist_done = true;
    }

    // -----------------------------------------------------------------------
    // Tab management
    // -----------------------------------------------------------------------

    fn next_tab_id(&self) -> u64 {
        self.panes.iter().flat_map(|p| p.tabs.iter()).map(|t| t.id).max().unwrap_or(0) + 1
    }

    pub fn sync_search_input(&mut self) {
        let tab = self.active_tab();
        self.search_input = tab.search.as_ref().map(|s| s.raw.clone()).unwrap_or_default();
        self.search_dirty_at = None;
    }

    pub fn new_tab(&mut self, pane: usize, at: Option<PathBuf>) {
        let dir = at.unwrap_or_else(|| self.panes[pane].tab().cwd.clone());
        if !dir.is_dir() {
            self.push_toast(format!("Not a folder: {}", dir.display()), ToastKind::Error);
            return;
        }
        let id = self.next_tab_id();
        let mut tab = Tab::new(id, &dir);
        tab.search = None;
        self.panes[pane].tabs.push(tab);
        let idx = self.panes[pane].tabs.len() - 1;
        self.panes[pane].active = idx;
        self.refresh_tab(pane, idx, false);
        if pane == self.active_pane {
            self.sync_search_input();
        }
        self.prefs.record_visit(&dir);
        self.save_prefs();
    }

    pub fn close_tab(&mut self, pane: usize, idx: usize) {
        let pane_ref = &mut self.panes[pane];
        if pane_ref.tabs.len() <= 1 {
            // Keep one tab, return it Home.
            let home = dirs::home_dir().unwrap_or_else(|| PathBuf::from("/"));
            self.navigate(pane, &home, true);
            return;
        }
        pane_ref.tabs.remove(idx);
        if pane_ref.active >= pane_ref.tabs.len() {
            pane_ref.active = pane_ref.tabs.len() - 1;
        } else if pane_ref.active > idx {
            pane_ref.active -= 1;
        }
        if idx == pane_ref.active + 1 {
            pane_ref.active = idx.min(pane_ref.tabs.len() - 1);
        }
        let active = self.panes[pane].active;
        self.refresh_tab(pane, active, false);
        if pane == self.active_pane {
            self.sync_search_input();
        }
    }

    pub fn set_active_tab(&mut self, pane: usize, idx: usize) {
        if idx < self.panes[pane].tabs.len() {
            self.panes[pane].active = idx;
            let active = self.panes[pane].active;
            self.refresh_tab(pane, active, false);
            if pane == self.active_pane {
                self.sync_search_input();
            }
        }
    }

    pub fn cycle_tab(&mut self, pane: usize, delta: isize) {
        let n = self.panes[pane].tabs.len();
        if n <= 1 {
            return;
        }
        let cur = self.panes[pane].active as isize;
        let next = ((cur + delta).rem_euclid(n as isize)) as usize;
        self.set_active_tab(pane, next);
    }

    // -----------------------------------------------------------------------
    // Navigation & listing
    // -----------------------------------------------------------------------

    pub fn navigate(&mut self, pane: usize, path: &Path, record: bool) {
        let cleaned = util::clean_path(&util::expand_tilde(&path.to_string_lossy()));
        if !cleaned.is_dir() {
            self.push_toast(format!("Can’t open “{}”: not a folder", util::display_path(&cleaned)), ToastKind::Error);
            return;
        }
        let canonical = fs::canonicalize(&cleaned).unwrap_or(cleaned);
        let idx = self.panes[pane].active.min(self.panes[pane].tabs.len().saturating_sub(1));
        {
            let tab = &mut self.panes[pane].tabs[idx];
            tab.cwd = canonical.clone();
            tab.search = None;
            tab.tag_filter = None;
            tab.typeahead_clear();
            tab.preview_dir = None;
            tab.selection.clear();
            tab.cursor = None;
            tab.anchor = None;
            tab.scroll_to = None;
            tab.error = None;
            if record {
                tab.history.truncate(tab.history_pos + 1);
                if tab.history.last() != Some(&canonical) {
                    tab.history.push(canonical.clone());
                }
                if tab.history.len() > 60 {
                    let drop = tab.history.len() - 60;
                    tab.history.drain(0..drop);
                }
                tab.history_pos = tab.history.len().saturating_sub(1);
            }
        }
        self.prefs.record_visit(&canonical);
        self.refresh_tab(pane, idx, false);
        self.location_edit = None;
        if pane == self.active_pane {
            self.search_input.clear();
            self.search_dirty_at = None;
            self.search_focus = false;
            self.renaming_inline = None;
        }
        self.save_prefs();
    }

    pub fn go_history(&mut self, pane: usize, delta: isize) {
        let idx = self.panes[pane].active;
        let target = {
            let tab = &mut self.panes[pane].tabs[idx];
            let pos = tab.history_pos as isize + delta;
            if pos < 0 || pos as usize >= tab.history.len() {
                None
            } else {
                tab.history_pos = pos as usize;
                Some(tab.history[pos as usize].clone())
            }
        };
        if let Some(target) = target {
            self.navigate(pane, &target, false);
        }
    }

    pub fn go_up(&mut self, pane: usize) {
        let cwd = self.panes[pane].tab().cwd.clone();
        if let Some(parent) = cwd.parent() {
            let parent = parent.to_path_buf();
            if parent != cwd {
                self.navigate(pane, &parent, true);
            }
        }
    }

    pub fn refresh_tab(&mut self, pane: usize, idx: usize, force_sizes: bool) {
        if idx >= self.panes[pane].tabs.len() {
            return;
        }
        let cwd = self.panes[pane].tabs[idx].cwd.clone();
        let searching = self.panes[pane].tabs[idx].search.is_some();
        let rv = self.prefs.resolved_view(&cwd);
        if searching {
            self.run_search(pane, idx);
        } else {
            let hidden = self.prefs.hidden_files;
            let sizes = &self.dir_sizes;
            let prefs = &self.prefs;
            let tab = &mut self.panes[pane].tabs[idx];
            if tab.tag_filter.is_some() {
                load_tagged(tab, prefs, &rv.sort, sizes);
            } else {
                load_folder(tab, hidden, &rv.sort, sizes);
            }
        }
        if self.prefs.folder_sizes && !searching {
            self.request_sizes_in_tab(pane, idx, force_sizes);
        }
    }

    pub fn refresh_all(&mut self, force_sizes: bool) {
        for p in 0..2 {
            for t in 0..self.panes[p].tabs.len() {
                self.refresh_tab(p, t, force_sizes);
            }
        }
    }

    pub fn refresh_active(&mut self, force_sizes: bool) {
        let p = self.active_pane;
        let t = self.panes[p].active;
        self.refresh_tab(p, t, force_sizes);
    }

    /// Toggle the sidebar color-tag filter for the active tab.
    pub fn toggle_tag_filter(&mut self, tag: &str) {
        let pane = self.active_pane;
        let idx = self.panes[pane].active;
        let Some(tab) = self.panes[pane].tabs.get_mut(idx) else { return };
        tab.tag_filter = if tab.tag_filter.as_deref() == Some(tag) {
            None
        } else {
            Some(tag.to_string())
        };
        tab.search = None;
        self.search_input.clear();
        self.search_dirty_at = None;
        self.refresh_tab(pane, idx, false);
    }

    /// Re-apply active tag filters after a file's color tag changes.
    pub fn refresh_tag_filters(&mut self) {
        for p in 0..2 {
            for t in 0..self.panes[p].tabs.len() {
                if self.panes[p].tabs[t].tag_filter.is_some() {
                    self.refresh_tab(p, t, false);
                }
            }
        }
    }

    pub fn request_sizes_in_tab(&mut self, pane: usize, idx: usize, force: bool) {
        let dirs: Vec<PathBuf> = {
            let Some(tab) = self.panes[pane].tabs.get(idx) else { return };
            tab.entries
                .iter()
                .filter(|e| e.is_dir && !e.is_symlink && !e.path.starts_with("__filez_aggregate"))
                .map(|e| e.path.clone())
                .collect()
        };
        if force {
            for d in &dirs {
                self.dir_sizes.remove(d);
                self.size_inflight.remove(d);
            }
        }
        let mut batch: Vec<PathBuf> = Vec::new();
        for d in dirs {
            if !self.dir_sizes.contains_key(&d) && !self.size_inflight.contains(&d) {
                self.size_inflight.insert(d.clone());
                batch.push(d);
            }
        }
        if !batch.is_empty() {
            let _ = self.size_tx.send(batch);
        }
    }

    pub fn cloud_mount_point(&self, account: &filez_core::prefs::CloudAccount) -> PathBuf {
        let safe_name: String = account.id.chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '-' }).collect();
        self.paths.data_dir.join("cloud").join(safe_name)
    }

    pub fn connect_cloud_account(&mut self, account: &filez_core::prefs::CloudAccount) -> io::Result<PathBuf> {
        let mount_point = self.cloud_mount_point(account);
        self.cloud_mounts.mount(&account.remote_name, &mount_point)?;
        Ok(mount_point)
    }

    pub fn disconnect_cloud_account(&mut self, account: &filez_core::prefs::CloudAccount) -> io::Result<()> {
        self.cloud_mounts.disconnect(&account.remote_name)
    }

    pub fn check_for_updates(&mut self) {
        let tx = self.bg_tx.clone();
        let current = env!("CARGO_PKG_VERSION").to_string();
        self.update_status = Some(Err("Checking…".to_string()));
        let _ = thread::Builder::new().name("filez-update-check".into()).spawn(move || {
            let result = filez_core::updater::check_for_update(&current);
            // Receiver gone means the app is shutting down.
            let _ = tx.send(BgResult::UpdateCheck { result });
        });
    }

    pub fn download_update(&mut self, info: filez_core::updater::UpdateInfo) {
        let tx = self.bg_tx.clone();
        self.update_downloading = true;
        let _ = thread::Builder::new().name("filez-update-download".into()).spawn(move || {
            let cache = dirs::cache_dir().unwrap_or_else(std::env::temp_dir).join("filez-manager");
            let destination = cache.join(format!("filez-manager-{}.AppImage", info.latest));
            let result = filez_core::updater::download_appimage(&info, &destination)
                .map(|_| destination);
            // Receiver gone means the app is shutting down.
            let _ = tx.send(BgResult::UpdateDownload { result });
        });
    }

    pub fn resolved_for_tab(&self, pane: usize, idx: usize) -> filez_core::prefs::ResolvedView {
        let tab = self.tab_at(pane, idx);
        let mut view = self.prefs.resolved_view(&tab.cwd);
        if let Some(search) = &tab.search {
            view.sort = search.sort.unwrap_or_else(|| self.prefs.search_sort());
        }
        view
    }

    /// Ensure entries in a tab are sorted according to the resolved view.
    pub fn resort_tab(&mut self, pane: usize, idx: usize) {
        let cwd = self.tab_at(pane, idx).cwd.clone();
        let rv = self.prefs.resolved_view(&cwd);
        let sizes = &self.dir_sizes;
        if let Some(tab) = self.panes[pane].tabs.get_mut(idx) {
            if tab.search.is_none() {
                model::sort_entries(&mut tab.entries, &rv.sort, sizes);
            }
        }
    }

    // -----------------------------------------------------------------------
    // Search
    // -----------------------------------------------------------------------

    pub fn ensure_index_running(&mut self) {
        let st = self.index.status();
        if st.state == IndexState::Loading && !self.index.is_scanning() {
            let roots = filez_core::search::default_roots();
            self.index.start_scan(roots);
            self.index_building_at = Some(self.now());
            self.index_reported = None;
            self.push_toast("Building the search index in the background…", ToastKind::Info);
        }
    }

    pub fn submit_search(&mut self, raw: &str) {
        let pane = self.active_pane;
        let idx = self.panes[pane].active;
        self.submit_search_for(pane, idx, raw);
    }

    pub fn submit_search_for(&mut self, pane: usize, idx: usize, raw: &str) {
        if idx >= self.panes[pane].tabs.len() {
            return;
        }
        let raw = raw.trim().to_string();
        if raw.is_empty() {
            let tab = &mut self.panes[pane].tabs[idx];
            if tab.search.take().is_some() || tab.entries.is_empty() {
                self.refresh_tab(pane, idx, false);
            }
            return;
        }
        let q = SearchQuery::parse(&raw);
        {
            let tab = &mut self.panes[pane].tabs[idx];
            let prev_scope = tab.search.as_ref().map(|s| s.scope_here).unwrap_or(false);
            let mut st = SearchTab::new(&raw);
            st.query = q;
            st.scope_here = prev_scope;
            tab.search = Some(st);
        }
        self.ensure_index_running();
        self.run_search(pane, idx);
    }

    pub fn run_search(&mut self, pane: usize, idx: usize) {
        if idx >= self.panes[pane].tabs.len() {
            return;
        }
        let (raw, scope_here, cwd, sort) = {
            let Some(st) = self.panes[pane].tabs[idx].search.as_ref() else { return };
            (st.raw.clone(), st.scope_here, self.panes[pane].tabs[idx].cwd.clone(), st.sort)
        };
        let q = SearchQuery::parse(&raw);
        let root = if scope_here { Some(cwd.as_path()) } else { None };
        let docs: Vec<SearchDoc> = if q.is_empty() {
            Vec::new()
        } else {
            self.index.search(&q, root, 3000)
        };
        let total_size = filez_core::search::total_size(&docs);
        let mut entries = docs_to_entries(&docs);
        if let Some(tag) = self.panes[pane].tabs[idx].tag_filter.clone() {
            entries.retain(|entry| self.prefs.color_tag(&entry.path) == Some(tag.as_str()));
        }
        if let Some(spec) = sort {
            model::sort_entries(&mut entries, &spec, &self.dir_sizes);
        }
        self.panes[pane].tabs[idx].search = Some(SearchTab {
            raw,
            query: q,
            scope_here,
            total_size,
            last_docs: entries.len(),
            dirty_at: None,
            last_refresh: self.now(),
            searching: false,
            sort,
        });
        // Note: assignment above replaced the struct; preserve query object is fine.
        let entry_count = entries.len();
        {
            let tab = &mut self.panes[pane].tabs[idx];
            let prev_sel: HashSet<PathBuf> = tab.selection.iter().cloned().collect();
            let prev_cursor = tab.cursor.and_then(|i| tab.entries.get(i)).map(|e| e.path.clone());
            tab.entries = entries;
            tab.selection = tab.entries.iter().filter(|e| prev_sel.contains(&e.path)).map(|e| e.path.clone()).collect();
            tab.cursor = prev_cursor
                .and_then(|p| tab.entries.iter().position(|e| e.path == p))
                .or(if tab.entries.is_empty() { None } else { Some(0) });
            tab.anchor = tab.cursor;
            tab.scroll_to = tab.cursor;
        }
        let _ = entry_count;
        self.search_gen_seen = self.index.generation();
    }

    pub fn toggle_search_scope(&mut self) {
        let pane = self.active_pane;
        let idx = self.panes[pane].active;
        if let Some(st) = self.panes[pane].tabs[idx].search.as_mut() {
            st.scope_here = !st.scope_here;
            self.run_search(pane, idx);
            let msg = if self.tab_at(pane, idx).search.as_ref().map(|s| s.scope_here).unwrap_or(false) {
                "Search limited to this folder"
            } else {
                "Searching all indexed folders"
            };
            self.push_toast(msg, ToastKind::Info);
        } else {
            self.push_toast("Start a search first, then choose its scope", ToastKind::Info);
        }
    }

    // -----------------------------------------------------------------------
    // File operations
    // -----------------------------------------------------------------------

    pub fn replace_selection_with(&mut self, path: &Path) {
        let parent = path.parent().map(Path::to_path_buf).unwrap_or_default();
        for pane in &mut self.panes {
            for tab in &mut pane.tabs {
                if tab.search.is_none() && tab.cwd == parent && tab.entries.iter().any(|e| e.path == path) {
                    tab.select_path(path);
                }
            }
        }
    }

    pub fn refresh_parents_of(&mut self, paths: &[PathBuf]) {
        let parents: HashSet<PathBuf> = paths.iter().filter_map(|p| p.parent().map(Path::to_path_buf)).collect();
        for parent in &parents {
            self.thumbs.invalidate_dir(parent);
        }
        for p in 0..2 {
            for t in 0..self.panes[p].tabs.len() {
                let cwd = self.panes[p].tabs[t].cwd.clone();
                if parents.contains(&cwd) {
                    self.refresh_tab(p, t, true);
                }
            }
        }
    }

    pub fn default_app_for(&mut self, path: &Path) -> Option<filez_core::desktop_apps::DesktopApp> {
        if let Some((at, app)) = self.default_app_cache.get(path) {
            if at.elapsed() < Duration::from_secs(10) {
                return app.clone();
            }
        }
        let app = filez_core::desktop_apps::default_for(path);
        if self.default_app_cache.len() >= 128 {
            self.default_app_cache.clear();
        }
        self.default_app_cache.insert(path.to_owned(), (Instant::now(), app.clone()));
        app
    }

    pub fn open_path(&mut self, path: &Path, new_tab: bool) {
        if path.is_dir() {
            if new_tab {
                self.new_tab(self.active_pane, Some(path.to_path_buf()));
            } else {
                let pane = self.active_pane;
                self.navigate(pane, path, true);
            }
        } else if let Err(err) = fs_ops::open_path(path) {
            self.push_toast(format!("Couldn’t open “{}”: {err}", path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default()), ToastKind::Error);
        }
    }

    pub fn trash_paths(&mut self, paths: Vec<PathBuf>) {
        if paths.is_empty() {
            return;
        }
        let mut items: Vec<TrashRef> = Vec::new();
        let mut errors: Vec<String> = Vec::new();
        for p in &paths {
            match self.trash.trash(p) {
                Ok(item) => items.push(TrashRef { id: item.id.clone(), original: item.original_path.clone() }),
                Err(e) => errors.push(format!("{}: {e}", p.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default())),
            }
        }
        if !items.is_empty() {
            let n = items.len();
            self.log.record(UndoAction::Trash { items }, format!("Moved {n} item{} to Trash", if n == 1 { "" } else { "s" }));
            let _ = self.log.save();
            self.push_toast(format!("Moved {n} item{} to Trash", if n == 1 { "" } else { "s" }), ToastKind::Success);
            let mut all = paths.clone();
            all.sort();
            for pane in &mut self.panes {
                for tab in pane.tabs.iter_mut() {
                    tab.selection.clear();
                }
            }
            self.refresh_all(true);
        }
        if let Some(err) = errors.first() {
            self.push_toast(format!("Couldn’t trash {} item(s): {err}", errors.len()), ToastKind::Error);
        }
    }

    pub fn delete_paths_forever(&mut self, paths: Vec<PathBuf>) {
        let mut ok = 0usize;
        let mut first_err: Option<String> = None;
        for p in &paths {
            match fs_ops::delete_permanently(p) {
                Ok(()) => ok += 1,
                Err(e) => {
                    if first_err.is_none() {
                        first_err = Some(format!("{}: {e}", p.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default()));
                    }
                }
            }
        }
        if ok > 0 {
            self.push_toast(format!("Deleted {ok} item{} permanently", if ok == 1 { "" } else { "s" }), ToastKind::Success);
            self.refresh_all(true);
        }
        if let Some(err) = first_err {
            self.push_toast(format!("Couldn’t delete: {err}"), ToastKind::Error);
        }
    }

    pub fn undo_last(&mut self) {
        match self.log.undo_last(&self.trash) {
            Ok(outcome) => {
                if let Some(action) = self.log.entries().iter().find(|e| e.id == outcome.entry_id).map(|e| &e.action) {
                    let moves = Self::tag_moves(action, true);
                    if !moves.is_empty() {
                        self.prefs.relocate_color_tags(&moves);
                        self.save_prefs();
                    }
                }
                let _ = self.log.save();
                self.push_toast(format!("Undid: {}", outcome.description), ToastKind::Success);
                self.thumbs.clear();
                self.refresh_all(true);
            }
            Err(err) => self.push_toast(err.to_string(), ToastKind::Error),
        }
    }

    fn tag_moves(action: &UndoAction, reverse: bool) -> Vec<(PathBuf, PathBuf)> {
        let pairs: Vec<_> = match action {
            UndoAction::Rename { from, to } => vec![(from.clone(), to.clone())],
            UndoAction::BatchRename { pairs } => pairs.iter().map(|p| (p.before.clone(), p.after.clone())).collect(),
            UndoAction::Move { moves, .. } => moves.iter().map(|p| (p.from.clone(), p.to.clone())).collect(),
            _ => Vec::new(),
        };
        if reverse { pairs.into_iter().map(|(from, to)| (to, from)).collect() } else { pairs }
    }

    /// Ask for a transfer, showing the conflict dialog when needed.
    /// `from_cut` clears the cut clipboard once the transfer is queued.
    pub fn request_transfer(&mut self, kind: TransferKind, sources: Vec<PathBuf>, dest: &Path, verify: bool, from_cut: bool) {
        let mut sources: Vec<PathBuf> = sources.into_iter().filter(|p| p.symlink_metadata().is_ok()).collect();
        if kind == TransferKind::Move {
            sources.retain(|p| p.parent() != Some(dest));
        }
        if sources.is_empty() {
            if from_cut {
                self.clipboard = None;
                self.push_toast("Nothing to move here", ToastKind::Info);
            }
            return;
        }
        if let Some(blocker) = self.transfer_blocker(&sources, dest) {
            self.push_toast(blocker, ToastKind::Error);
            return;
        }
        let conflicts = ops::find_conflicts(&sources, dest);
        if !conflicts.is_empty() {
            let note = format!(
                "{} of {} item{} already exist{} in “{}”.",
                conflicts.len(),
                sources.len(),
                if sources.len() == 1 { "" } else { "s" },
                if conflicts.len() == 1 { "s" } else { "" },
                util::abbreviate_home(dest),
            );
            self.conflict = Some(ConflictDialog {
                sources,
                dest_dir: dest.to_path_buf(),
                kind,
                verify,
                conflicts,
                note,
                from_cut,
            });
        } else if self.enqueue_transfer(kind, sources, dest.to_path_buf(), verify, ConflictChoice::KeepBoth) && from_cut {
            self.clipboard = None;
        }
    }

    fn transfer_blocker(&self, sources: &[PathBuf], dest: &Path) -> Option<String> {
        for s in sources {
            if s.is_dir() && dest.starts_with(s) {
                return Some(format!("Can’t place “{}” inside itself", s.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default()));
            }
        }
        None
    }

    pub fn enqueue_transfer(&mut self, kind: TransferKind, sources: Vec<PathBuf>, dest: PathBuf, verify: bool, conflict: ConflictChoice) -> bool {
        if let Some(msg) = self.transfer_blocker(&sources, &dest) {
            self.push_toast(msg, ToastKind::Error);
            return false;
        }
        let n = sources.len();
        self.transfers.enqueue(TransferSpec { kind, sources, dest_dir: dest, verify, conflict });
        self.push_toast(format!("Queued {} of {n} item{}", kind.verb().to_lowercase(), if n == 1 { "" } else { "s" }), ToastKind::Info);
        true
    }

    pub fn resolve_conflict(&mut self, choice: Option<ConflictChoice>) {
        let Some(dlg) = self.conflict.take() else { return };
        let Some(choice) = choice else {
            self.push_toast("Transfer cancelled", ToastKind::Info);
            return;
        };
        let queued = self.enqueue_transfer(dlg.kind, dlg.sources, dlg.dest_dir, dlg.verify, choice);
        if queued && dlg.from_cut {
            self.clipboard = None;
        }
    }

    // -----------------------------------------------------------------------
    // Dialog submissions
    // -----------------------------------------------------------------------

    pub fn submit_rename(&mut self, name: String) {
        let Some(dlg) = self.rename.take() else { return };
        let name = name.trim().to_string();
        if name.is_empty() || !util::valid_file_name(&name) {
            self.rename = Some(SingleRename { path: dlg.path, name, error: Some("Enter a valid name (no slashes or reserved characters).".into()), focus: true });
            return;
        }
        let parent = dlg.path.parent().map(Path::to_path_buf).unwrap_or_default();
        let dest = parent.join(&name);
        if dest == dlg.path {
            self.push_toast("Name unchanged", ToastKind::Info);
            return;
        }
        if dest.symlink_metadata().is_ok() {
            self.rename = Some(SingleRename { path: dlg.path, name: name.clone(), error: Some(format!("“{name}” already exists in this folder.")), focus: true });
            return;
        }
        match fs::rename(&dlg.path, &dest) {
            Ok(()) => {
                self.prefs.relocate_color_tags(&[(dlg.path.clone(), dest.clone())]);
                self.save_prefs();
                let old = dlg.path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
                self.log.record(UndoAction::Rename { from: dlg.path.clone(), to: dest.clone() }, format!("Renamed “{old}” to “{name}”"));
                let _ = self.log.save();
                self.thumbs.invalidate_dir(&parent);
                self.refresh_parents_of(&[dlg.path.clone(), dest.clone()]);
                self.replace_selection_with(&dest);
                self.push_toast(format!("Renamed to “{name}”"), ToastKind::Success);
            }
            Err(err) => {
                self.rename = Some(SingleRename { path: dlg.path, name, error: Some(format!("Rename failed: {err}")), focus: true });
            }
        }
    }

    pub fn submit_new_item(&mut self, name: String) {
        let Some(dlg) = self.new_item.take() else { return };
        let name = name.trim().to_string();
        let kind = dlg.kind;
        if name.is_empty() || !util::valid_file_name(&name) {
            self.new_item = Some(NewItemDialog { kind, name, error: Some("Enter a valid name (no slashes or reserved characters).".into()), focus: true });
            return;
        }
        let parent = self.active_tab().cwd.clone();
        let existing = parent.join(&name);
        if existing.symlink_metadata().is_ok() {
            let err = format!("“{name}” already exists in this folder.");
            self.new_item = Some(NewItemDialog { kind, name, error: Some(err), focus: true });
            return;
        }
        let result = match kind {
            NewKind::Folder => fs_ops::create_folder(&parent, &name),
            NewKind::File => fs_ops::create_file(&parent, &name),
        };
        match result {
            Ok(path) => {
                let what = if kind == NewKind::Folder { "Created folder" } else { "Created file" };
                self.log.record(UndoAction::Create { paths: vec![path.clone()] }, format!("{what} “{name}”"));
                let _ = self.log.save();
                self.thumbs.invalidate_dir(&parent);
                self.refresh_parents_of(std::slice::from_ref(&path));
                self.replace_selection_with(&path);
                self.push_toast(format!("{what} “{name}”"), ToastKind::Success);
            }
            Err(err) => {
                self.new_item = Some(NewItemDialog { kind, name, error: Some(format!("Couldn’t create it: {err}")), focus: true });
            }
        }
    }

    pub fn submit_save_search(&mut self, name: String, query: String) {
        let Some(dlg) = self.save_search.take() else { return };
        let name_t = name.trim().to_string();
        let query_t = query.trim().to_string();
        if name_t.is_empty() || query_t.is_empty() {
            self.save_search = Some(SaveSearchDialog { name: name_t, query: query_t, error: Some("Give the search a name and a query.".into()), focus: true });
            return;
        }
        if self.prefs.add_saved_search(&name_t, &query_t) {
            self.save_prefs();
            self.push_toast(format!("Saved search “{name_t}”"), ToastKind::Success);
        } else {
            self.save_search = Some(SaveSearchDialog { name: name_t, query: query_t, error: dlg.error, focus: true });
        }
    }

    pub fn submit_compress(&mut self, name: String) {
        let Some(dlg) = self.compress.take() else { return };
        let mut name = name.trim().to_string();
        if name.is_empty() || !util::valid_file_name(&name) {
            self.compress = Some(CompressDialog { sources: dlg.sources, name, error: Some("Enter a valid archive name.".into()), focus: true });
            return;
        }
        if !name.to_lowercase().ends_with(".zip") {
            name.push_str(".zip");
        }
        let parent = self.active_tab().cwd.clone();
        let dest = parent.join(&name);
        if dest.symlink_metadata().is_ok() {
            let err = format!("“{name}” already exists in this folder.");
            self.compress = Some(CompressDialog { sources: dlg.sources, name, error: Some(err), focus: true });
            return;
        }
        let sources = dlg.sources;
        let n = sources.len();
        let tx = self.bg_tx.clone();
        let dest_thread = dest.clone();
        let sources_thread = sources.clone();
        let _ = thread::Builder::new().name("filez-compress".into()).spawn(move || {
            let result = archive::create_zip(&sources_thread, &dest_thread).map_err(|e| e.to_string());
            let _ = tx.send(BgResult::Compress { dest: dest_thread, result });
        });
        self.push_toast(format!("Compressing {n} item{} into “{name}”…", if n == 1 { "" } else { "s" }), ToastKind::Info);
    }

    pub fn compress_sources(&mut self, sources: Vec<PathBuf>) {
        if sources.is_empty() {
            return;
        }
        let name = archive::archive_default_name(&sources, ArchiveFormat::Zip);
        self.compress = Some(CompressDialog { sources, name, error: None, focus: true });
    }

    pub fn extract_async(&mut self, archive_path: PathBuf, dest: PathBuf) {
        let tx = self.bg_tx.clone();
        let src = archive_path.clone();
        let _ = thread::Builder::new().name("filez-extract".into()).spawn(move || {
            let result = archive::extract_all(&src, &dest).map_err(|e| e.to_string());
            let _ = tx.send(BgResult::Extract { archive: src, result });
        });
        let name = archive_path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
        self.push_toast(format!("Extracting “{name}”…"), ToastKind::Info);
    }

    pub fn open_archive_overlay(&mut self, path: PathBuf) {
        match archive::list_entries(&path) {
            Ok(entries) => {
                let selected = if entries.is_empty() { None } else { Some(0) };
                self.overlay = Some(Overlay::Archive(ArchiveState { path, entries, error: None, selected, preview: None, extracting: false }));
            }
            Err(err) => self.push_toast(format!("Can’t open archive: {err}"), ToastKind::Error),
        }
    }

    pub fn apply_batch_rename(&mut self, state: &BatchRenameState) -> Result<usize, String> {
        let plan = batch_rename::plan_renames(&state.paths, &state.options);
        if let Some(err) = &plan.error {
            return Err(err.clone());
        }
        if plan.has_conflicts() {
            return Err("Resolve the highlighted conflicts before applying.".into());
        }
        let count = plan.applyable_count();
        if count == 0 {
            return Err("Nothing to rename — adjust the options above.".into());
        }
        let pairs = batch_rename::apply_rename_plan(&plan).map_err(|e| e.to_string())?;
        let n = pairs.len();
        let moves: Vec<_> = pairs.iter().map(|p| (p.before.clone(), p.after.clone())).collect();
        self.prefs.relocate_color_tags(&moves);
        self.save_prefs();
        self.log.record(UndoAction::BatchRename { pairs }, format!("Batch renamed {n} item{}", if n == 1 { "" } else { "s" }));
        let _ = self.log.save();
        let parents: Vec<PathBuf> = state.paths.iter().filter_map(|p| p.parent().map(Path::to_path_buf)).collect();
        for p in &parents {
            self.thumbs.invalidate_dir(p);
        }
        self.refresh_all(true);
        self.push_toast(format!("Renamed {n} item{}", if n == 1 { "" } else { "s" }), ToastKind::Success);
        Ok(n)
    }

    pub fn confirm_action(&mut self, action: ConfirmAction) {
        match action {
            ConfirmAction::DeletePaths(paths) => self.delete_paths_forever(paths),
            ConfirmAction::EmptyTrash => match self.trash.empty() {
                Ok(n) => {
                    self.push_toast(format!("Emptied Trash ({n} item{})", if n == 1 { "" } else { "s" }), ToastKind::Success);
                    self.refresh_trash_overlay();
                }
                Err(err) => self.push_toast(format!("Couldn’t empty Trash: {err}"), ToastKind::Error),
            },
            ConfirmAction::PurgeTrash(id) => match self.trash.purge(&id) {
                Ok(()) => {
                    self.push_toast("Deleted item from Trash", ToastKind::Success);
                    self.refresh_trash_overlay();
                }
                Err(err) => self.push_toast(format!("Couldn’t delete item: {err}"), ToastKind::Error),
            },
            ConfirmAction::PurgeTrashMany(ids) => {
                let mut removed = 0usize;
                let mut first_err: Option<String> = None;
                for id in &ids {
                    match self.trash.purge(id) {
                        Ok(()) => removed += 1,
                        Err(err) => {
                            if first_err.is_none() {
                                first_err = Some(err.to_string());
                            }
                        }
                    }
                }
                if removed > 0 {
                    self.push_toast(
                        format!("Deleted {removed} item{} from Trash", if removed == 1 { "" } else { "s" }),
                        ToastKind::Success,
                    );
                    self.refresh_trash_overlay();
                }
                if let Some(err) = first_err {
                    self.push_toast(format!("Couldn’t delete some items: {err}"), ToastKind::Error);
                }
            }
            ConfirmAction::CleanDirs(dirs) => {
                let mut cleaned = 0usize;
                let mut first_err = None;
                for d in &dirs {
                    match fs::remove_dir_all(d) {
                        Ok(()) => cleaned += 1,
                        Err(e) => {
                            if first_err.is_none() {
                                first_err = Some(e.to_string());
                            }
                        }
                    }
                }
                if cleaned > 0 {
                    self.push_toast(format!("Removed {cleaned} build director{}", if cleaned == 1 { "y" } else { "ies" }), ToastKind::Success);
                    self.refresh_all(true);
                }
                if let Some(e) = first_err {
                    self.push_toast(format!("Some build folders couldn’t be removed: {e}"), ToastKind::Error);
                }
            }
            ConfirmAction::ClearHistory => {
                self.log.clear();
                let _ = self.log.save();
                self.push_toast("Operation history cleared", ToastKind::Info);
            }
        }
    }

    pub fn refresh_trash_overlay(&mut self) {
        let items = self.trash.list();
        if let Some(Overlay::Trash(state)) = self.overlay.as_mut() {
            let ids: HashSet<String> = items.iter().map(|i| i.id.clone()).collect();
            state.selected.retain(|id| ids.contains(id));
            state.items = items;
        }
    }

    // -----------------------------------------------------------------------
    // Duplicates & treemap background work
    // -----------------------------------------------------------------------

    pub fn start_duplicates(&mut self, root: PathBuf) {
        // Cancel any previous job.
        if let Some(Overlay::Duplicates(prev)) = &self.overlay {
            prev.cancel.store(true, Ordering::Relaxed);
        }
        let cancel = Arc::new(AtomicBool::new(false));
        let (tx, rx) = mpsc::channel::<DupMsg>();
        let c = cancel.clone();
        let scan_root = root.clone();
        let _ = thread::Builder::new().name("filez-dups".into()).spawn(move || {
            dup_scan(&scan_root, &c, &tx);
        });
        self.overlay = Some(Overlay::Duplicates(DuplicatesState {
            root,
            phase: DupPhase::Running,
            scanned: 0,
            hashed: 0,
            groups: Vec::new(),
            selected: BTreeSet::new(),
            cancel,
            rx: Some(rx),
            error: None,
        }));
    }

    pub fn start_treemap_scan(&mut self, root: &Path) {
        self.treemap.cancel.store(true, Ordering::Relaxed);
        let cancel = Arc::new(AtomicBool::new(false));
        let (tx, rx) = mpsc::channel::<DiskNode>();
        let c = cancel.clone();
        let r = root.to_path_buf();
        let _ = thread::Builder::new().name("filez-treemap".into()).spawn(move || {
            let node = treemap::scan_disk_tree(&r, DiskScanOptions::default(), &c);
            let _ = tx.send(node);
        });
        self.treemap = TreemapState {
            root: root.to_path_buf(),
            node: None,
            zoom: Vec::new(),
            scanning: true,
            cancel,
            rx: Some(rx),
            selected: None,
        };
    }

    // -----------------------------------------------------------------------
    // Git & project info
    // -----------------------------------------------------------------------

    pub fn ensure_git_for_visible_tabs(&mut self) {
        if !self.prefs.show_git {
            return;
        }
        let now = self.now();
        let mut dirs: Vec<PathBuf> = Vec::new();
        for p in 0..2 {
            if p == 1 && !self.dual {
                continue;
            }
            for tab in &self.panes[p].tabs {
                if tab.search.is_some() || tab.cwd == Path::new("__filez_aggregate") {
                    continue;
                }
                if !dirs.contains(&tab.cwd) {
                    dirs.push(tab.cwd.clone());
                }
            }
        }
        for dir in dirs {
            let stale = match self.git_cache.get(&dir) {
                Some((at, _)) => now - *at > 5.0,
                None => true,
            };
            if stale {
                let info = git::status(&dir);
                self.git_cache.insert(dir, (now, info));
            }
        }
        // Keep the map bounded.
        if self.git_cache.len() > 64 {
            let visible: HashSet<PathBuf> = self.panes.iter().flat_map(|p| p.tabs.iter().map(|t| t.cwd.clone())).collect();
            self.git_cache.retain(|k, _| visible.contains(k));
        }
    }

    pub fn git_for(&self, dir: &Path) -> Option<&GitInfo> {
        self.git_cache.get(dir).map(|(_, info)| info).filter(|info| info.is_repo)
    }

    pub fn git_detail_for(&mut self, path: &Path) -> Option<(GitInfo, char)> {
        let now = self.now();
        if let Some((p, at, info)) = &self.git_detail {
            if p == path && now - *at < 4.0 {
                return info.clone();
            }
        }
        let info = git::status_for(path);
        self.git_detail = Some((path.to_path_buf(), now, info.clone()));
        info
    }

    pub fn project_info_for(&mut self, dir: &Path) -> Option<preview::ProjectInfo> {
        if let Some((p, info)) = &self.project_cache {
            if p == dir {
                return info.clone();
            }
        }
        let info = preview::project_info(dir);
        self.project_cache = Some((dir.to_path_buf(), info.clone()));
        info
    }

    // -----------------------------------------------------------------------
    // Preview cache
    // -----------------------------------------------------------------------

    pub fn preview_for(&mut self, entry: &FileEntry) -> Option<&PreviewData> {
        if entry.is_dir {
            self.preview = None;
            return None;
        }
        let modified = entry.modified.and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map(|d| d.as_secs());
        let key = PreviewKey { path: entry.path.clone(), size: entry.size, modified };
        let stale = match &self.preview {
            Some((k, _)) => *k != key,
            None => true,
        };
        if stale {
            let data = preview_ui::build_preview(&entry.path, entry.size, modified);
            self.preview = Some((key, data));
        }
        self.preview.as_ref().map(|(_, d)| d)
    }

    // -----------------------------------------------------------------------
    // Action dispatch
    // -----------------------------------------------------------------------

    pub fn run_action(&mut self, action: Action, ctx: &Context) {
        self.run_action_in(self.active_pane, action, ctx);
    }

    fn targets(&self, pane: usize) -> Vec<PathBuf> {
        self.panes[pane].tab().target_paths()
    }

    pub fn run_action_in(&mut self, pane: usize, action: Action, ctx: &Context) {
        let pane = pane.min(1);
        match action {
            Action::InPane(p, inner) => self.run_action_in(p, *inner, ctx),
            Action::GoTo(path) => {
                self.active_pane = pane;
                self.navigate(pane, &path, true);
            }
            Action::GoToInNewTab(path) => {
                self.new_tab(pane, Some(path));
            }
            Action::Back => self.go_history(pane, -1),
            Action::Forward => self.go_history(pane, 1),
            Action::Up => self.go_up(pane),
            Action::Home => {
                let home = dirs::home_dir().unwrap_or_else(|| PathBuf::from("/"));
                self.navigate(pane, &home, true);
            }
            Action::Refresh => {
                let cwd = self.tab_at(pane, self.panes[pane].active).cwd.clone();
                self.thumbs.invalidate_dir(&cwd);
                self.columns_cache.clear();
                self.volumes = fs_ops::volumes();
                self.network_locations = fs_ops::network_locations();
                self.refresh_all(true);
            }
            Action::RevealPath(path) => {
                let parent = path.parent().map(Path::to_path_buf);
                if let Some(parent) = parent {
                    self.active_pane = pane;
                    self.navigate(pane, &parent, true);
                    self.replace_selection_with(&path);
                }
            }
            Action::OpenPath(path) => self.open_path(&path, false),
            Action::OpenWith(path) => self.overlay = Some(Overlay::OpenWith(OpenWithState::new(path))),
            Action::OpenWithDefault(path) => {
                if let Some(app) = self.default_app_for(&path) {
                    if let Err(err) = filez_core::desktop_apps::open_with(&app, &path) {
                        self.push_toast(err.to_string(), ToastKind::Error);
                    }
                } else {
                    self.push_toast("No default application is registered", ToastKind::Error);
                }
            }
            Action::OpenPathNewTab(path) => self.open_path(&path, true),
            Action::OpenTerminal => {
                let cwd = self.tab_at(pane, self.panes[pane].active).cwd.clone();
                match fs_ops::spawn_terminal_in(&cwd) {
                    Ok(()) => self.push_toast("Opened terminal", ToastKind::Info),
                    Err(err) => self.push_toast(format!("Couldn’t open a terminal: {err}"), ToastKind::Error),
                }
            }
            Action::OpenTerminalIn(path) => match fs_ops::spawn_terminal_in(&path) {
                Ok(()) => self.push_toast("Opened terminal", ToastKind::Info),
                Err(err) => self.push_toast(format!("Couldn’t open a terminal: {err}"), ToastKind::Error),
            },
            Action::OpenEditor => {
                let targets = self.targets(pane);
                let Some(first) = targets.first().cloned() else { return };
                let (dir, file) = if first.is_dir() {
                    (first.clone(), first.clone())
                } else {
                    (first.parent().map(Path::to_path_buf).unwrap_or_else(|| first.clone()), first.clone())
                };
                match fs_ops::open_in_editor(&dir, &file) {
                    Ok(()) => self.push_toast(format!("Opening {} in your editor", file.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default()), ToastKind::Info),
                    Err(err) => self.push_toast(format!("Couldn’t open editor: {err}"), ToastKind::Error),
                }
            }
            Action::NewTab => self.new_tab(pane, None),
            Action::NextTab => self.cycle_tab(pane, 1),
            Action::PrevTab => self.cycle_tab(pane, -1),
            Action::CloseTab => {
                let idx = self.panes[pane].active;
                self.close_tab(pane, idx);
            }
            Action::MoveTab(from, to) => {
                let tabs = &mut self.panes[pane].tabs;
                if from < tabs.len() && to < tabs.len() && from != to {
                    let t = tabs.remove(from);
                    tabs.insert(to, t);
                    self.panes[pane].active = to;
                }
            }
            Action::SelectAll => {
                let tab = self.panes[pane].tab_mut();
                tab.selection = tab.entries.iter().map(|e| e.path.clone()).collect();
                if tab.cursor.is_none() && !tab.entries.is_empty() {
                    tab.cursor = Some(0);
                    tab.anchor = Some(0);
                }
            }
            Action::ClearSelection => {
                let tab = self.panes[pane].tab_mut();
                tab.selection.clear();
                tab.typeahead_clear();
            }
            Action::InvertSelection => {
                let tab = self.panes[pane].tab_mut();
                let all: Vec<PathBuf> = tab.entries.iter().map(|e| e.path.clone()).collect();
                for p in all {
                    if !tab.selection.remove(&p) {
                        tab.selection.insert(p);
                    }
                }
            }
            Action::View(v) => {
                let cwd = self.tab_at(pane, self.panes[pane].active).cwd.clone();
                self.prefs.set_folder_view(&cwd, FolderView { view: Some(v), sort: None, icon_size: None });
                if v == ViewMode::DiskUsage {
                    let same = self.treemap.root == cwd && (self.treemap.node.is_some() || self.treemap.scanning);
                    if !same {
                        self.start_treemap_scan(&cwd);
                    }
                }
                self.save_prefs();
            }
            Action::SortBy(key) => {
                let idx = self.panes[pane].active;
                let cwd = self.tab_at(pane, idx).cwd.clone();
                let rv = self.resolved_for_tab(pane, idx);
                let descending = if rv.sort.key == key { rv.sort.descending } else { false };
                let spec = SortSpec { key, descending, folders_first: rv.sort.folders_first };
                if let Some(search) = self.panes[pane].tabs[idx].search.as_mut() {
                    search.sort = Some(spec);
                    if key == SortKey::Relevance {
                        self.run_search(pane, idx);
                    } else {
                        resort_entries(&mut self.panes[pane].tabs[idx], &spec, &self.dir_sizes);
                    }
                } else {
                    self.prefs.set_folder_view(&cwd, FolderView { view: None, sort: Some(spec), icon_size: None });
                    self.resort_tab(pane, idx);
                    self.save_prefs();
                }
            }
            Action::ToggleSortDir => {
                let idx = self.panes[pane].active;
                let cwd = self.tab_at(pane, idx).cwd.clone();
                let current = self.resolved_for_tab(pane, idx).sort;
                let spec = SortSpec { descending: !current.descending, ..current };
                if let Some(search) = self.panes[pane].tabs[idx].search.as_mut() {
                    search.sort = Some(spec);
                    resort_entries(&mut self.panes[pane].tabs[idx], &spec, &self.dir_sizes);
                } else {
                    self.prefs.set_folder_view(&cwd, FolderView { view: None, sort: Some(spec), icon_size: None });
                    self.resort_tab(pane, idx);
                    self.save_prefs();
                }
            }
            Action::ToggleHidden => {
                self.prefs.hidden_files = !self.prefs.hidden_files;
                let on = self.prefs.hidden_files;
                self.refresh_all(false);
                self.save_prefs();
                self.push_toast(if on { "Showing hidden files" } else { "Hiding dotfiles" }, ToastKind::Info);
            }
            Action::ToggleFolderSizes => {
                self.prefs.folder_sizes = !self.prefs.folder_sizes;
                if self.prefs.folder_sizes {
                    for p in 0..2 {
                        for t in 0..self.panes[p].tabs.len() {
                            self.request_sizes_in_tab(p, t, false);
                        }
                    }
                }
                let on = self.prefs.folder_sizes;
                self.refresh_all(false);
                self.save_prefs();
                self.push_toast(if on { "Measuring folder sizes" } else { "Folder size measurement off" }, ToastKind::Info);
            }
            Action::ToggleGit => {
                self.prefs.show_git = !self.prefs.show_git;
                self.git_cache.clear();
                self.save_prefs();
            }
            Action::ToggleVerify => {
                self.prefs.verify_copies = !self.prefs.verify_copies;
                let on = self.prefs.verify_copies;
                self.save_prefs();
                self.push_toast(if on { "Copies will be verified after writing" } else { "Copy verification off" }, ToastKind::Info);
            }
            Action::ToggleDual => {
                self.dual = !self.dual;
                self.save_prefs();
                if self.dual {
                    let idx = self.panes[1].active;
                    self.refresh_tab(1, idx, false);
                }
            }
            Action::ToggleInspector => {
                self.inspector_open = !self.inspector_open;
                self.save_prefs();
            }
            Action::ToggleSidebar => {
                self.sidebar_open = !self.sidebar_open;
            }
            Action::SetIconSize(n) => {
                let cwd = self.tab_at(pane, self.panes[pane].active).cwd.clone();
                self.prefs.set_folder_view(&cwd, FolderView { view: None, sort: None, icon_size: Some(n.clamp(48, 256)) });
                self.save_prefs();
            }
            Action::ZoomIn => self.zoom(ctx, 1.0),
            Action::ZoomOut => self.zoom(ctx, -1.0),
            Action::ZoomReset => {
                self.prefs.font_scale = 1.0;
                self.prefs.icon_size = 92;
                if let Some(tab) = self.panes[pane].tabs.get(self.panes[pane].active) {
                    let cwd = tab.cwd.clone();
                    if let Some(custom) = self.prefs.folder_views.get_mut(&cwd.to_string_lossy().to_string()) {
                        custom.icon_size = None;
                    }
                }
                self.save_prefs();
            }
            Action::ResetFolderView => {
                let cwd = self.tab_at(pane, self.panes[pane].active).cwd.clone();
                self.prefs.reset_folder_view(&cwd);
                self.save_prefs();
                let idx = self.panes[pane].active;
                self.refresh_tab(pane, idx, false);
                self.push_toast("Folder view reset to defaults", ToastKind::Info);
            }
            Action::ToggleFavorite => {
                let cwd = self.tab_at(pane, self.panes[pane].active).cwd.clone();
                let added = if self.prefs.is_favorite(&cwd) {
                    self.prefs.remove_favorite(&cwd);
                    false
                } else {
                    self.prefs.set_favorite(&cwd);
                    true
                };
                self.save_prefs();
                self.push_toast(if added { "Added to Favorites" } else { "Removed from Favorites" }, ToastKind::Info);
            }
            Action::OpenCursor => {
                let tab = self.tab_at(pane, self.panes[pane].active);
                let targets = tab.target_entries();
                let mut dir_to_open: Option<PathBuf> = None;
                let mut files: Vec<PathBuf> = Vec::new();
                for e in targets {
                    if dir_to_open.is_some() {
                        break;
                    }
                    if e.is_dir {
                        dir_to_open = Some(e.path.clone());
                    } else {
                        files.push(e.path.clone());
                    }
                }
                if let Some(dir) = dir_to_open {
                    self.active_pane = pane;
                    self.navigate(pane, &dir, true);
                } else if files.len() == 1 && archive::detect_format(&files[0]).is_some() {
                    // Enter or double-click on a supported archive opens the
                    // built-in archive browser; "Open" in the context menu
                    // still hands it to the desktop's default application.
                    let archive = files.remove(0);
                    self.open_archive_overlay(archive);
                } else {
                    for f in files.into_iter().take(12) {
                        if let Err(err) = fs_ops::open_path(&f) {
                            self.push_toast(format!("Couldn't open \"{}\": {err}", f.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default()), ToastKind::Error);
                        }
                    }
                }
            }
            Action::QuickLook => {
                if matches!(self.overlay, Some(Overlay::QuickLook(_))) {
                    self.overlay = None;
                } else if let Some(e) = self.panes[pane].tab().primary() {
                    self.overlay = Some(Overlay::QuickLook(QuickLookState { path: e.path.clone() }));
                }
            }
            Action::QuickLookPath(path) => {
                self.overlay = Some(Overlay::QuickLook(QuickLookState { path }));
            }
            Action::CopySelection => {
                let targets = self.targets(pane);
                if targets.is_empty() {
                    return;
                }
                let n = targets.len();
                // Also expose the paths as text, both for pasting elsewhere and
                // because egui-winit only delivers Ctrl+V as a Paste event while
                // the system clipboard is non-empty.
                let text = targets.iter().map(|p| p.to_string_lossy().to_string()).collect::<Vec<_>>().join("\n");
                ctx.copy_text(text);
                self.clipboard = Some(Clip::Copy(targets));
                self.push_toast(format!("Copied {n} item{} to the clipboard", if n == 1 { "" } else { "s" }), ToastKind::Info);
            }
            Action::CutSelection => {
                let targets = self.targets(pane);
                if targets.is_empty() {
                    return;
                }
                let n = targets.len();
                let text = targets.iter().map(|p| p.to_string_lossy().to_string()).collect::<Vec<_>>().join("\n");
                ctx.copy_text(text);
                self.clipboard = Some(Clip::Cut(targets));
                self.push_toast(format!("Cut {n} item{}", if n == 1 { "" } else { "s" }), ToastKind::Info);
            }
            Action::Paste => {
                let Some(clip) = self.clipboard.clone() else {
                    self.push_toast("Clipboard is empty", ToastKind::Info);
                    return;
                };
                let dest = self.tab_at(pane, self.panes[pane].active).cwd.clone();
                match clip {
                    Clip::Copy(sources) => self.request_transfer(TransferKind::Copy, sources, &dest, self.prefs.verify_copies, false),
                    Clip::Cut(sources) => self.request_transfer(TransferKind::Move, sources, &dest, self.prefs.verify_copies, true),
                }
            }
            Action::DuplicateSelection => {
                let targets = self.targets(pane);
                if targets.is_empty() {
                    return;
                }
                let mut by_parent: HashMap<PathBuf, Vec<PathBuf>> = HashMap::new();
                for t in targets {
                    if let Some(parent) = t.parent() {
                        by_parent.entry(parent.to_path_buf()).or_default().push(t);
                    }
                }
                let mut parents: Vec<PathBuf> = by_parent.keys().cloned().collect();
                parents.sort();
                for parent in parents {
                    if let Some(sources) = by_parent.remove(&parent) {
                        self.request_transfer(TransferKind::Copy, sources, &parent, self.prefs.verify_copies, false);
                    }
                }
            }
            Action::TrashSelection => {
                let targets = self.targets(pane);
                self.trash_paths(targets);
            }
            Action::DeletePermanently => {
                let targets = self.targets(pane);
                if targets.is_empty() {
                    return;
                }
                let names: Vec<String> = targets.iter().filter_map(|p| p.file_name().map(|n| n.to_string_lossy().to_string())).take(3).collect();
                let more = targets.len().saturating_sub(names.len());
                let listing = if more > 0 { format!("{} and {more} more", names.join(", ")) } else { names.join(", ") };
                self.confirm = Some(ConfirmDialog {
                    title: "Delete permanently?".into(),
                    message: format!("This permanently deletes {} item{} ({listing}). This cannot be undone.", targets.len(), if targets.len() == 1 { "" } else { "s" }),
                    confirm_label: "Delete Permanently".into(),
                    danger: true,
                    action: ConfirmAction::DeletePaths(targets),
                });
            }
            Action::RenameSelection => {
                let targets = self.targets(pane);
                if targets.len() > 1 {
                    self.overlay = Some(Overlay::BatchRename(BatchRenameState::new(targets)));
                } else if let Some(path) = targets.first() {
                    let name = path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
                    self.rename = Some(SingleRename { path: path.clone(), name, error: None, focus: true });
                }
            }
            Action::RenamePath(path) => {
                let name = path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
                self.rename = Some(SingleRename { path, name, error: None, focus: true });
            }
            Action::BatchRename => {
                let targets = self.targets(pane);
                if targets.is_empty() {
                    self.push_toast("Select items to rename first", ToastKind::Info);
                } else {
                    self.overlay = Some(Overlay::BatchRename(BatchRenameState::new(targets)));
                }
            }
            Action::NewFolder => {
                self.new_item = Some(NewItemDialog::new(NewKind::Folder));
            }
            Action::NewFile => {
                self.new_item = Some(NewItemDialog::new(NewKind::File));
            }
            Action::Compress => {
                let targets = self.targets(pane);
                if targets.is_empty() {
                    self.push_toast("Select items to compress first", ToastKind::Info);
                } else {
                    self.compress_sources(targets);
                }
            }
            Action::ExtractArchive => {
                let targets = self.targets(pane);
                let archive_path = targets.iter().find(|p| archive::detect_format(p).is_some()).cloned();
                if let Some(path) = archive_path {
                    self.open_archive_overlay(path);
                } else {
                    self.push_toast("Select a ZIP, TAR or TAR.GZ archive first", ToastKind::Info);
                }
            }
            Action::ExtractHere(path) => {
                let dest = self.tab_at(pane, self.panes[pane].active).cwd.clone();
                self.extract_async(path, dest);
            }
            Action::CopyPath => {
                let targets = self.targets(pane);
                if targets.is_empty() {
                    return;
                }
                let text = targets.iter().map(|p| p.to_string_lossy().to_string()).collect::<Vec<_>>().join("\n");
                ctx.copy_text(text);
                self.push_toast(format!("Copied {} path{}", targets.len(), if targets.len() == 1 { "" } else { "s" }), ToastKind::Info);
            }
            Action::CopyName => {
                let targets = self.targets(pane);
                if targets.is_empty() {
                    return;
                }
                let text = targets.iter().filter_map(|p| p.file_name().map(|n| n.to_string_lossy().to_string())).collect::<Vec<_>>().join("\n");
                ctx.copy_text(text);
                self.push_toast("Copied name", ToastKind::Info);
            }
            Action::Undo => self.undo_last(),
            Action::FocusSearch => {
                self.search_focus = true;
                self.location_edit = None;
                self.overlay = None;
            }
            Action::ClearSearch => {
                self.search_input.clear();
                self.search_focus = false;
                self.search_dirty_at = None;
                self.submit_search("");
            }
            Action::ToggleSearchScope => self.toggle_search_scope(),
            Action::SaveCurrentSearch => {
                let query = if self.search_input.trim().is_empty() {
                    self.panes[pane].tab().search.as_ref().map(|s| s.raw.clone()).unwrap_or_default()
                } else {
                    self.search_input.clone()
                };
                if query.trim().is_empty() {
                    self.push_toast("Run a search first, then save it", ToastKind::Info);
                } else {
                    self.save_search = Some(SaveSearchDialog { name: String::new(), query, error: None, focus: true });
                }
            }
            Action::ApplySavedSearch(name) => {
                let Some(q) = self.prefs.saved_searches.iter().find(|s| s.name == name).map(|s| s.query.clone()) else { return };
                self.active_pane = pane;
                self.search_input = q.clone();
                self.submit_search(&q);
                self.search_focus = false;
            }
            Action::DeleteSavedSearch(name) => {
                self.prefs.saved_searches.retain(|s| s.name != name);
                self.save_prefs();
                self.push_toast(format!("Removed saved search “{name}”"), ToastKind::Info);
            }
            Action::RebuildIndex => {
                let roots = filez_core::search::default_roots();
                self.index.start_scan(roots);
                self.index_building_at = Some(self.now());
                self.index_reported = None;
                self.push_toast("Rebuilding the search index…", ToastKind::Info);
            }
            Action::CancelIndexScan => {
                self.index.cancel();
                self.push_toast("Stopping index scan…", ToastKind::Info);
            }
            Action::FindDuplicates => {
                let root = self.tab_at(pane, self.panes[pane].active).cwd.clone();
                self.start_duplicates(root);
            }
            Action::OpenAsArchive(path) => self.open_archive_overlay(path),
            Action::OpenPalette => {
                if matches!(self.overlay, Some(Overlay::Palette(_))) {
                    self.overlay = None;
                } else {
                    self.palette_recent = self.prefs.frecency.top(util::now_unix(), 400);
                    self.overlay = Some(Overlay::Palette(PaletteState::new()));
                }
            }
            Action::OpenSettings => self.overlay = Some(Overlay::Settings(SettingsTab::default())),
            Action::OpenShortcuts => self.overlay = Some(Overlay::Shortcuts),
            Action::OpenQueue => self.overlay = Some(Overlay::Queue),
            Action::OpenHistory => self.overlay = Some(Overlay::History),
            Action::OpenTrash => {
                let items = self.trash.list();
                self.overlay = Some(Overlay::Trash(TrashState { items, selected: BTreeSet::new() }));
            }
            Action::CloseOverlay => {
                if let Some(ov) = self.overlay.take() {
                    // Closing the palette or trash doesn't need extra work.
                    drop(ov);
                }
            }
            Action::SetTheme(id) => {
                self.prefs.theme = id;
                self.save_prefs();
                self.apply_theme_if_needed(ctx);
            }
            Action::ReloadThemes => {
                self.catalog = theme::catalog(&self.paths.themes_dir());
                self.theme_sig = None;
                self.apply_theme_if_needed(ctx);
                let n = self.catalog.len();
                self.push_toast(format!("Loaded {n} themes"), ToastKind::Info);
            }
            Action::SaveWorkspace => {
                let active = self.active_pane;
                let name = self.tab_at(active, self.panes[active].active)
                    .cwd
                    .file_name()
                    .map(|n| n.to_string_lossy().to_string())
                    .filter(|n| !n.is_empty())
                    .unwrap_or_else(|| "Workspace".into());
                let primary: Vec<PathBuf> = if active == 0 {
                    self.panes[0].tabs.iter().map(|t| t.cwd.clone()).collect()
                } else {
                    self.panes[1].tabs.iter().map(|t| t.cwd.clone()).collect()
                };
                let secondary: Vec<PathBuf> = if active == 0 {
                    self.panes[1].tabs.iter().map(|t| t.cwd.clone()).collect()
                } else {
                    self.panes[0].tabs.iter().map(|t| t.cwd.clone()).collect()
                };
                let ws = Workspace {
                    name: name.clone(),
                    tabs: primary,
                    active: self.panes[active].active,
                    dual_pane: self.dual,
                    secondary_tabs: secondary,
                };
                self.prefs.save_workspace(ws);
                self.save_prefs();
                self.push_toast(format!("Saved workspace “{name}”"), ToastKind::Success);
            }
            Action::OpenWorkspace(idx) => {
                let Some(ws) = self.prefs.workspaces.get(idx).cloned() else { return };
                let tabs: Vec<PathBuf> = ws.tabs.into_iter().filter(|p| p.is_dir()).collect();
                let secondary: Vec<PathBuf> = ws.secondary_tabs.into_iter().filter(|p| p.is_dir()).collect();
                if tabs.is_empty() {
                    self.push_toast("That workspace has no existing folders", ToastKind::Error);
                    return;
                }
                self.panes[0].tabs = tabs.iter().map(|d| { let id = self.next_tab_id(); Tab::new(id, d) }).collect();
                self.panes[0].active = ws.active.min(tabs.len() - 1);
                self.panes[1].tabs = if secondary.is_empty() {
                    let home = dirs::home_dir().unwrap_or_else(|| tabs[0].clone());
                    let id = self.next_tab_id();
                    vec![Tab::new(id, &home)]
                } else {
                    secondary.iter().map(|d| { let id = self.next_tab_id(); Tab::new(id, d) }).collect()
                };
                self.panes[1].active = 0;
                self.dual = ws.dual_pane;
                self.active_pane = 0;
                self.overlay = None;
                for p in 0..2 {
                    for t in 0..self.panes[p].tabs.len() {
                        self.refresh_tab(p, t, false);
                    }
                }
                self.sync_search_input();
                self.push_toast(format!("Opened workspace “{}”", ws.name), ToastKind::Success);
            }
            Action::DeleteWorkspace(idx) => {
                if idx < self.prefs.workspaces.len() {
                    let ws = self.prefs.workspaces.remove(idx);
                    self.save_prefs();
                    self.push_toast(format!("Deleted workspace “{}”", ws.name), ToastKind::Info);
                }
            }
            Action::ClearHistory => {
                self.confirm = Some(ConfirmDialog {
                    title: "Clear operation history?".into(),
                    message: "The undo history will be forgotten. Files themselves are not touched.".into(),
                    confirm_label: "Clear History".into(),
                    danger: false,
                    action: ConfirmAction::ClearHistory,
                });
            }
            Action::ClearThumbs => {
                self.thumbs.clear();
                self.push_toast("Thumbnail cache cleared", ToastKind::Info);
            }
            Action::ClearRecentFolders => {
                self.prefs.frecency = filez_core::frecency::Frecency::default();
                self.save_prefs();
                self.push_toast("Recent folders cleared", ToastKind::Info);
            }
            Action::Quit => {
                self.persist();
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
        }
    }

    pub fn zoom(&mut self, _ctx: &Context, dir: f32) {
        let pane = self.active_pane;
        let idx = self.panes[pane].active;
        let cwd = self.tab_at(pane, idx).cwd.clone();
        let rv = self.prefs.resolved_view(&cwd);
        let view = if self.tab_at(pane, idx).search.is_some() { self.prefs.view } else { rv.view };
        if view == ViewMode::Icons || view == ViewMode::Gallery {
            let step = if view == ViewMode::Gallery { 24 } else { 16 };
            let next = (rv.icon_size as i32 + if dir > 0.0 { step } else { -step }).clamp(48, 256) as u32;
            self.prefs.set_folder_view(&cwd, FolderView { view: None, sort: None, icon_size: Some(next) });
        } else {
            self.prefs.font_scale = (self.prefs.font_scale + dir * 0.06).clamp(0.8, 1.4);
            self.apply_theme_if_needed(_ctx);
        }
        self.save_prefs();
    }

    // -----------------------------------------------------------------------
    // Background polling
    // -----------------------------------------------------------------------

    fn poll_background(&mut self, ctx: &Context, now: f64) {
        self.cloud_mounts.prune_finished();
        // Convert completed thumbnail decodes into egui textures every frame.
        // Without this poll, raster image previews remain in the loading state.
        if self.thumbs.poll(ctx) {
            ctx.request_repaint();
        }

        // 1. Folder sizes.
        let mut sizes_changed = false;
        while let Ok((path, opt)) = self.size_rx.try_recv() {
            self.size_inflight.remove(&path);
            if let Some(size) = opt {
                self.dir_sizes.insert(path, size);
                sizes_changed = true;
            }
        }
        if sizes_changed {
            // Re-sort tabs that sort by size so newly measured folders move.
            let mut need_resort: Vec<(usize, usize)> = Vec::new();
            for p in 0..2 {
                for (t, tab) in self.panes[p].tabs.iter().enumerate() {
                    if tab.search.is_some() {
                        continue;
                    }
                    let rv = self.prefs.resolved_view(&tab.cwd);
                    if rv.sort.key == SortKey::Size || rv.sort.key == SortKey::Kind {
                        need_resort.push((p, t));
                    }
                }
            }
            let sizes = &self.dir_sizes;
            for (p, t) in need_resort {
                let cwd = self.panes[p].tabs[t].cwd.clone();
                let rv = self.prefs.resolved_view(&cwd);
                let tab = &mut self.panes[p].tabs[t];
                let cursor_path = tab.cursor.and_then(|i| tab.entries.get(i)).map(|e| e.path.clone());
                model::sort_entries(&mut tab.entries, &rv.sort, sizes);
                tab.cursor = cursor_path.and_then(|p| tab.entries.iter().position(|e| e.path == p));
                tab.anchor = tab.cursor;
            }
        }

        // 2. Archive background results.
        while let Ok(res) = self.bg_rx.try_recv() {
            match res {
                BgResult::Compress { dest, result } => match result {
                    Ok(created) => {
                        self.log.record(UndoAction::Compress { created: vec![created.clone()] }, format!("Compressed items into “{}”", created.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default()));
                        let _ = self.log.save();
                        self.push_toast(format!("Created “{}”", created.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default()), ToastKind::Success);
                        self.refresh_parents_of(std::slice::from_ref(&created));
                        self.refresh_parents_of(std::slice::from_ref(&dest));
                    }
                    Err(err) => self.push_toast(format!("Compression failed: {err}"), ToastKind::Error),
                },
                BgResult::Extract { archive, result } => match result {
                    Ok(created) => {
                        let name = archive.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
                        let n = created.len();
                        self.log.record(UndoAction::Extract { created: created.clone() }, format!("Extracted {n} item{} from “{name}”", if n == 1 { "" } else { "s" }));
                        let _ = self.log.save();
                        self.push_toast(format!("Extracted {n} item{} from “{name}”", if n == 1 { "" } else { "s" }), ToastKind::Success);
                        if let Some(parent) = archive.parent() {
                            self.thumbs.invalidate_dir(parent);
                        }
                        self.refresh_parents_of(&created);
                        if let Some(parent) = archive.parent() {
                            self.refresh_parents_of(&[parent.to_path_buf()]);
                        }
                        if let Some(Overlay::Archive(st)) = self.overlay.as_mut() {
                            st.extracting = false;
                        }
                    }
                    Err(err) => {
                        self.push_toast(format!("Extraction failed: {err}"), ToastKind::Error);
                        if let Some(Overlay::Archive(st)) = self.overlay.as_mut() {
                            st.extracting = false;
                        }
                    }
                },
                BgResult::UpdateCheck { result } => {
                    match &result {
                        Ok(Some(info)) => self.push_toast(format!("Update available: {}", info.latest), ToastKind::Info),
                        Ok(None) => self.push_toast("FileZ Manager is up to date", ToastKind::Success),
                        Err(err) => self.push_toast(err.clone(), ToastKind::Error),
                    }
                    self.update_status = Some(result);
                }
                BgResult::UpdateDownload { result } => {
                    self.update_downloading = false;
                    match result {
                        Ok(path) => self.push_toast(format!("Downloaded update to {}", path.display()), ToastKind::Success),
                        Err(err) => self.push_toast(format!("Update download failed: {err}"), ToastKind::Error),
                    }
                }
            }
        }

        // 3. Transfers.
        let jobs = self.transfers.jobs();
        let mut finished: Vec<ops::TransferJob> = Vec::new();
        for job in &jobs {
            let prev = self.job_states.get(&job.id);
            let terminal = job.state.is_terminal();
            match prev {
                Some(p) if p.is_terminal() => {}
                None if terminal => {
                    // Job finished before we ever observed it running (fast copy).
                    finished.push(job.clone());
                }
                _ if terminal => finished.push(job.clone()),
                _ => {}
            }
            self.job_states.insert(job.id, job.state.clone());
        }
        // Drop state for jobs that no longer exist (cleared finished jobs).
        let live_ids: HashSet<u64> = jobs.iter().map(|j| j.id).collect();
        self.job_states.retain(|id, _| live_ids.contains(id));
        for job in finished {
            self.on_job_finished(&job);
        }

        // 4. Index status / search refresh.
        let st = self.index.status();
        if st.state == IndexState::Ready && self.index_reported != st.last_built && st.last_built.is_some() {
            self.index_reported = st.last_built;
            if self.index_building_at.take().is_some() {
                self.push_toast(format!("Search index ready · {} items", util::human_count(self.index.doc_count())), ToastKind::Success);
            }
        }
        let gen = self.index.generation();
        let scanning = self.index.is_scanning();
        let mut refresh_searches = gen != self.search_gen_seen;
        if scanning {
            // While a scan is running, refresh visible searches once a second.
            for tab in &self.panes[self.active_pane].tabs {
                if let Some(s) = &tab.search {
                    if now - s.last_refresh > 1.0 {
                        refresh_searches = true;
                    }
                }
            }
        }
        if refresh_searches {
            self.search_gen_seen = gen;
            for p in 0..2 {
                for t in 0..self.panes[p].tabs.len() {
                    if self.panes[p].tabs[t].search.is_some() {
                        self.run_search(p, t);
                    }
                }
            }
        }

        // 5. Treemap scan completion.
        if let Some(rx) = &self.treemap.rx {
            match rx.try_recv() {
                Ok(node) => {
                    self.treemap.node = Some(node);
                    self.treemap.scanning = false;
                    self.treemap.rx = None;
                    self.treemap.zoom.clear();
                    self.treemap.selected = None;
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.treemap.scanning = false;
                    self.treemap.rx = None;
                }
                Err(mpsc::TryRecvError::Empty) => {}
            }
        }

        // 6. Duplicate finder messages.
        if let Some(Overlay::Duplicates(st)) = &mut self.overlay {
            if let Some(rx) = &st.rx {
                let mut done = false;
                loop {
                    match rx.try_recv() {
                        Ok(DupMsg::Progress { scanned, hashed }) => {
                            st.scanned = scanned;
                            st.hashed = hashed;
                        }
                        Ok(DupMsg::Group(paths)) => st.groups.push(paths),
                        Ok(DupMsg::Done) => {
                            st.phase = DupPhase::Done;
                            done = true;
                        }
                        Err(mpsc::TryRecvError::Empty) => break,
                        Err(mpsc::TryRecvError::Disconnected) => {
                            if st.phase == DupPhase::Running {
                                st.phase = DupPhase::Done;
                            }
                            done = true;
                            break;
                        }
                    }
                }
                if done {
                    st.rx = None;
                }
            }
        }

        // 7. Filesystem watcher events.
        if let Some(rx) = &self.watch_rx {
            let mut got = false;
            while let Ok(paths) = rx.try_recv() {
                for p in paths {
                    let dir = if p.is_dir() { p } else { p.parent().map(Path::to_path_buf).unwrap_or(p) };
                    self.watch_dirty.insert(dir);
                    got = true;
                }
            }
            if got {
                self.watch_flush_at = Some(now + 0.3);
            }
        }
        if let Some(at) = self.watch_flush_at {
            if now >= at {
                self.watch_flush_at = None;
                let dirs: Vec<PathBuf> = self.watch_dirty.drain().collect();
                let watched = self.watched_dir.clone();
                let _ = dirs;
                // Re-read any visible tab whose watched folder changed.
                for p in 0..2 {
                    for t in 0..self.panes[p].tabs.len() {
                        let cwd = self.panes[p].tabs[t].cwd.clone();
                        let touched = watched.as_ref() == Some(&cwd);
                        if touched {
                            self.thumbs.invalidate_dir(&cwd);
                            self.columns_cache.remove(&cwd);
                            self.refresh_tab(p, t, false);
                        }
                    }
                }
            }
        }

        // 8. Debounced live search typing.
        if let Some(at) = self.search_dirty_at {
            if now >= at {
                self.search_dirty_at = None;
                let raw = self.search_input.clone();
                self.submit_search(&raw);
            }
        }

        // 9. Expire toasts.
        self.toasts.retain(|t| t.expires > now);

        // 10. Keep quick look in sync with the cursor.
        let primary = self.active_tab().primary().map(|e| e.path.clone());
        if let Some(Overlay::QuickLook(q)) = &mut self.overlay {
            match primary {
                Some(p) => {
                    if q.path != p {
                        q.path = p;
                    }
                }
                None => self.overlay = None,
            }
        }

        // 11. Newly opened / closed tabs change the active view signature.
        let sig = (self.active_pane, self.panes[self.active_pane].active, self.active_tab().id);
        if sig != self.last_tab_sig {
            let first = self.last_tab_sig.0 == usize::MAX;
            self.last_tab_sig = sig;
            if !first {
                self.sync_search_input();
                self.renaming_inline = None;
            }
        }
    }

    fn on_job_finished(&mut self, job: &ops::TransferJob) {
        let verb = job.kind.verb();
        match &job.state {
            TransferState::Completed => {
                if let Some((action, desc)) = self.transfers.take_undo(job.id) {
                    if job.kind == TransferKind::Move {
                        let mut moves = Self::tag_moves(&action, false);
                        // Cross-filesystem moves can be recorded as individual children.
                        // Include completed top-level moves to retain tags on the folder itself.
                        for (source, destination) in job.sources.iter().zip(&job.destinations) {
                            if source.symlink_metadata().is_err() && destination.symlink_metadata().is_ok() {
                                moves.push((source.clone(), destination.clone()));
                            }
                        }
                        self.prefs.relocate_color_tags(&moves);
                        self.save_prefs();
                    }
                    self.log.record(action, desc);
                    let _ = self.log.save();
                }
                let n = job.destinations.len();
                self.push_toast(
                    format!("{verb} finished · {n} item{} → {}", if n == 1 { "" } else { "s" }, util::abbreviate_home(&job.dest_dir)),
                    ToastKind::Success,
                );
                self.thumbs.invalidate_dir(&job.dest_dir);
                for s in &job.sources {
                    if let Some(parent) = s.parent() {
                        self.thumbs.invalidate_dir(parent);
                    }
                }
                self.refresh_all(true);
            }
            TransferState::Failed(errors) => {
                let first = errors.first().cloned().unwrap_or_else(|| "unknown error".into());
                self.push_toast(format!("{verb} failed: {first}"), ToastKind::Error);
                self.refresh_all(true);
            }
            TransferState::Cancelled => {
                self.push_toast(format!("{verb} cancelled"), ToastKind::Info);
                self.refresh_all(true);
            }
            _ => {}
        }
    }

    // -----------------------------------------------------------------------
    // Filesystem watcher
    // -----------------------------------------------------------------------

    fn sync_watcher(&mut self, ctx: &Context, now: f64) {
        let _ = ctx;
        let desired = self.active_tab().cwd.clone();
        if self.watched_dir.as_ref() == Some(&desired) {
            return;
        }
        self.watcher = None;
        self.watch_rx = None;
        self.watched_dir = None;
        self.watch_dirty.clear();
        self.watch_flush_at = None;
        if !desired.is_dir() {
            return;
        }
        let (tx, rx) = mpsc::channel::<Vec<PathBuf>>();
        let watcher = notify::recommended_watcher(move |res: Result<notify::Event, notify::Error>| {
            if let Ok(ev) = res {
                if matches!(
                    ev.kind,
                    notify::EventKind::Create(_) | notify::EventKind::Modify(_) | notify::EventKind::Remove(_) | notify::EventKind::Any | notify::EventKind::Other
                ) {
                    let _ = tx.send(ev.paths);
                }
            }
        });
        if let Ok(mut w) = watcher {
            use notify::Watcher as _;
            if w.watch(&desired, notify::RecursiveMode::NonRecursive).is_ok() {
                self.watcher = Some(w);
                self.watch_rx = Some(rx);
                self.watched_dir = Some(desired);
                let _ = now;
            }
        }
    }

    // -----------------------------------------------------------------------
    // Title
    // -----------------------------------------------------------------------

    fn update_title(&mut self, ctx: &Context) {
        let tab = self.active_tab();
        let title = if tab.search.is_some() || tab.tag_filter.is_some() {
            format!("{} — FileZ Manager", tab.title())
        } else {
            format!("{} — FileZ Manager", tab.cwd.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| tab.cwd.display().to_string()))
        };
        if title != self.window_title {
            ctx.send_viewport_cmd(egui::ViewportCommand::Title(title.clone()));
            self.window_title = title;
        }
    }

    // -----------------------------------------------------------------------
    // Keyboard handling
    // -----------------------------------------------------------------------

    fn dialogs_open(&self) -> bool {
        self.confirm.is_some() || self.rename.is_some() || self.new_item.is_some() || self.compress.is_some() || self.conflict.is_some() || self.save_search.is_some()
    }

    pub fn overlay_blocking(&self) -> bool {
        match &self.overlay {
            None => false,
            Some(Overlay::QuickLook(_)) => false,
            Some(_) => true,
        }
    }

    fn handle_keys(&mut self, ctx: &Context) {
        if self.drop_menu.is_some() { return; }
        if self.dialogs_open() {
            return;
        }
        let palette_open = matches!(self.overlay, Some(Overlay::Palette(_)));
        let ctrl_k = ctx.input_mut(|i| i.consume_key(Modifiers::CTRL, Key::K));
        if ctrl_k {
            if self.overlay_blocking() && !palette_open {
                return;
            }
            self.run_action(Action::OpenPalette, ctx);
            return;
        }
        if self.overlay_blocking() {
            return;
        }
        let quick_look = matches!(self.overlay, Some(Overlay::QuickLook(_)));
        if quick_look
            && ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape) || i.consume_key(Modifiers::NONE, Key::Space))
        {
            self.run_action(Action::QuickLook, ctx);
        }

        // Shortcuts that work even while a text field has keyboard focus.
        let mods = ctx.input(|i| i.modifiers);
        let shift = mods.shift;
        let ctrl = mods.ctrl || mods.command;

        let pressed = |ctx: &Context, modifiers: Modifiers, key: Key| -> bool { ctx.input_mut(|i| i.consume_key(modifiers, key)) };

        if pressed(ctx, Modifiers::CTRL | Modifiers::SHIFT, Key::N) {
            self.run_action(Action::NewFolder, ctx);
            return;
        }
        if pressed(ctx, Modifiers::CTRL, Key::F) {
            self.run_action(Action::FocusSearch, ctx);
            return;
        }
        if pressed(ctx, Modifiers::CTRL, Key::L) {
            let cwd = self.active_tab().cwd.clone();
            self.location_edit = Some(cwd.to_string_lossy().to_string());
            self.location_focus = true;
            self.search_focus = false;
            return;
        }

        if ctx.wants_keyboard_input() {
            return;
        }

        // If quick look is open only navigation and close are allowed.
        let allow_file_actions = !quick_look;

        // egui-winit turns Ctrl+C / Ctrl+X / Ctrl+V into clipboard events
        // rather than key presses, so file-manager copy, cut and paste must be
        // read from those events. egui-winit also emits `Copy` for
        // Ctrl+Shift+C, which we use for Copy Path.
        if allow_file_actions {
            let shift_mod = ctx.input(|i| i.modifiers.shift);
            let ctrl_mod = ctx.input(|i| i.modifiers.ctrl || i.modifiers.command);
            let mut clip_action: Option<Action> = None;
            ctx.input_mut(|i| {
                i.events.retain(|event| {
                    if clip_action.is_some() {
                        return true;
                    }
                    match event {
                        egui::Event::Copy => {
                            clip_action = Some(if shift_mod && ctrl_mod { Action::CopyPath } else { Action::CopySelection });
                            false
                        }
                        egui::Event::Cut => {
                            // On Windows egui-winit reports Shift+Delete as Cut.
                            clip_action = Some(if cfg!(target_os = "windows") && shift_mod && !ctrl_mod {
                                Action::DeletePermanently
                            } else {
                                Action::CutSelection
                            });
                            false
                        }
                        egui::Event::Paste(_) => {
                            clip_action = Some(Action::Paste);
                            false
                        }
                        _ => true,
                    }
                });
            });
            if let Some(action) = clip_action {
                self.run_action(action, ctx);
                return;
            }
        }

        // Ctrl+Shift combinations first (matches_logically ignores Shift for Ctrl patterns).
        if allow_file_actions {
            if pressed(ctx, Modifiers::CTRL | Modifiers::SHIFT, Key::Tab) {
                self.run_action(Action::PrevTab, ctx);
                return;
            }
            if pressed(ctx, Modifiers::CTRL | Modifiers::SHIFT, Key::F) {
                self.run_action(Action::ToggleFavorite, ctx);
                return;
            }
            if pressed(ctx, Modifiers::CTRL | Modifiers::SHIFT, Key::C) {
                self.run_action(Action::CopyPath, ctx);
                return;
            }
            if pressed(ctx, Modifiers::CTRL | Modifiers::SHIFT, Key::A) {
                self.run_action(Action::InvertSelection, ctx);
                return;
            }
            if pressed(ctx, Modifiers::CTRL | Modifiers::SHIFT, Key::S) {
                self.run_action(Action::ToggleFolderSizes, ctx);
                return;
            }
            if pressed(ctx, Modifiers::CTRL | Modifiers::SHIFT, Key::Z) {
                // Redo is not tracked; swallow to avoid odd fallthrough.
                return;
            }
        }

        if allow_file_actions {
            // Ctrl shortcuts.
            let ctrl_map: [(Key, Action); 18] = [
                (Key::A, Action::SelectAll),
                (Key::C, Action::CopySelection),
                (Key::X, Action::CutSelection),
                (Key::V, Action::Paste),
                (Key::D, Action::DuplicateSelection),
                (Key::Z, Action::Undo),
                (Key::H, Action::ToggleHidden),
                (Key::I, Action::ToggleInspector),
                (Key::T, Action::NewTab),
                (Key::W, Action::CloseTab),
                (Key::Tab, Action::NextTab),
                (Key::Backslash, Action::ToggleDual),
                (Key::Num1, Action::View(ViewMode::Icons)),
                (Key::Num2, Action::View(ViewMode::List)),
                (Key::Num3, Action::View(ViewMode::Columns)),
                (Key::Num4, Action::View(ViewMode::Gallery)),
                (Key::Num5, Action::View(ViewMode::DiskUsage)),
                (Key::Comma, Action::OpenSettings),
            ];
            for (key, action) in ctrl_map {
                if pressed(ctx, Modifiers::CTRL, key) {
                    self.run_action(action, ctx);
                    return;
                }
            }
            if pressed(ctx, Modifiers::CTRL, Key::Plus) || pressed(ctx, Modifiers::CTRL, Key::Equals) {
                self.run_action(Action::ZoomIn, ctx);
                return;
            }
            if pressed(ctx, Modifiers::CTRL, Key::Minus) {
                self.run_action(Action::ZoomOut, ctx);
                return;
            }
            if pressed(ctx, Modifiers::CTRL, Key::Num0) {
                self.run_action(Action::ZoomReset, ctx);
                return;
            }
        }

        // Physical mouse back/forward buttons (egui maps them to Extra1/Extra2).
        if allow_file_actions {
            let mouse_back = ctx.input(|i| i.pointer.button_pressed(egui::PointerButton::Extra1));
            let mouse_forward = ctx.input(|i| i.pointer.button_pressed(egui::PointerButton::Extra2));
            if mouse_back {
                self.run_action(Action::Back, ctx);
                return;
            }
            if mouse_forward {
                self.run_action(Action::Forward, ctx);
                return;
            }
        }

        // Alt shortcuts.
        if allow_file_actions {
            if pressed(ctx, Modifiers::ALT, Key::ArrowLeft) {
                self.run_action(Action::Back, ctx);
                return;
            }
            if pressed(ctx, Modifiers::ALT, Key::ArrowRight) {
                self.run_action(Action::Forward, ctx);
                return;
            }
            if pressed(ctx, Modifiers::ALT, Key::ArrowUp) {
                self.run_action(Action::Up, ctx);
                return;
            }
        }

        // Function keys.
        if pressed(ctx, Modifiers::NONE, Key::F1) {
            if allow_file_actions {
                self.run_action(Action::OpenShortcuts, ctx);
            }
            return;
        }
        if allow_file_actions && pressed(ctx, Modifiers::SHIFT, Key::F2) {
            self.run_action(Action::BatchRename, ctx);
            return;
        }
        if allow_file_actions && pressed(ctx, Modifiers::NONE, Key::F2) {
            self.run_action(Action::RenameSelection, ctx);
            return;
        }
        if allow_file_actions && pressed(ctx, Modifiers::NONE, Key::F5) {
            self.run_action(Action::Refresh, ctx);
            return;
        }

        // Space = Quick Look.
        if pressed(ctx, Modifiers::NONE, Key::Space) && !quick_look {
            if allow_file_actions {
                self.run_action(Action::QuickLook, ctx);
            }
            return;
        }

        // Delete / Shift+Delete.
        if allow_file_actions && pressed(ctx, Modifiers::SHIFT, Key::Delete) {
            self.run_action(Action::DeletePermanently, ctx);
            return;
        }
        if allow_file_actions && pressed(ctx, Modifiers::NONE, Key::Delete) {
            self.run_action(Action::TrashSelection, ctx);
            return;
        }

        // Enter opens, Backspace goes up.
        if pressed(ctx, Modifiers::NONE, Key::Enter) {
            self.run_action(Action::OpenCursor, ctx);
            return;
        }
        if allow_file_actions && pressed(ctx, Modifiers::NONE, Key::Backspace) {
            self.run_action(Action::Up, ctx);
            return;
        }

        // Escape.
        if pressed(ctx, Modifiers::NONE, Key::Escape) {
            if quick_look {
                self.run_action(Action::QuickLook, ctx);
            } else if !self.active_tab().selection.is_empty() {
                self.run_action(Action::ClearSelection, ctx);
            } else {
                self.active_tab_mut().typeahead_clear();
                self.renaming_inline = None;
            }
            return;
        }

        // Navigation keys.
        let pane = self.active_pane;
        let idx = self.panes[pane].active;
        let len = self.panes[pane].tabs[idx].entries.len();
        if len == 0 {
            return;
        }
        let cur = self.panes[pane].tabs[idx].cursor.unwrap_or(0).min(len - 1);

        let up_plain = pressed(ctx, Modifiers::NONE, Key::ArrowUp);
        let up_ctrl = pressed(ctx, Modifiers::CTRL, Key::ArrowUp);
        let down_plain = pressed(ctx, Modifiers::NONE, Key::ArrowDown);
        let down_ctrl = pressed(ctx, Modifiers::CTRL, Key::ArrowDown);
        let left = pressed(ctx, Modifiers::NONE, Key::ArrowLeft) || pressed(ctx, Modifiers::CTRL, Key::ArrowLeft);
        let right = pressed(ctx, Modifiers::NONE, Key::ArrowRight) || pressed(ctx, Modifiers::CTRL, Key::ArrowRight);
        let home = pressed(ctx, Modifiers::NONE, Key::Home) || pressed(ctx, Modifiers::CTRL, Key::Home);
        let end = pressed(ctx, Modifiers::NONE, Key::End) || pressed(ctx, Modifiers::CTRL, Key::End);
        let pgup = pressed(ctx, Modifiers::NONE, Key::PageUp);
        let pgdn = pressed(ctx, Modifiers::NONE, Key::PageDown);

        let grid_cols = if self.resolved_for_tab(pane, idx).view == ViewMode::Icons { self.icons_columns(pane, idx).max(1) } else { 1 };
        let step = if grid_cols > 1 { grid_cols } else { 14 };

        let target: Option<usize> = if up_plain || up_ctrl {
            if grid_cols > 1 && cur >= grid_cols { Some(cur - grid_cols) } else if cur > 0 { Some(cur.saturating_sub(grid_cols)) } else { None }
        } else if down_plain || down_ctrl {
            if grid_cols > 1 { Some((cur + grid_cols).min(len - 1)) } else { Some((cur + 1).min(len - 1)) }
        } else if left {
            Some(cur.saturating_sub(1))
        } else if right {
            Some((cur + 1).min(len - 1))
        } else if home {
            Some(0)
        } else if end {
            Some(len - 1)
        } else if pgup {
            Some(cur.saturating_sub(step))
        } else if pgdn {
            Some((cur + step).min(len - 1))
        } else {
            None
        };
        if let Some(t) = target {
            let extend = shift;
            let keep_selection = up_ctrl || down_ctrl;
            let tab = &mut self.panes[pane].tabs[idx];
            tab.move_cursor(Some(t), extend, keep_selection);
            self.focus_file_area = true;
            return;
        }

        // Type-ahead (plain text events; skip when quick look is open).
        if !quick_look && !ctrl && !mods.alt && !mods.mac_cmd {
            let now = self.now();
            let texts: Vec<String> = ctx.input(|i| {
                i.events
                    .iter()
                    .filter_map(|e| match e {
                        egui::Event::Text(t) => Some(t.clone()),
                        _ => None,
                    })
                    .collect()
            });
            let mut typed = String::new();
            for t in texts {
                if t.chars().all(|c| !c.is_control()) && !t.is_empty() {
                    typed.push_str(&t);
                }
            }
            if !typed.is_empty() {
                let tab = &mut self.panes[pane].tabs[idx];
                tab.typeahead_push(&typed, now);
                self.focus_file_area = true;
            }
        }
    }

    pub fn icons_columns(&self, pane: usize, idx: usize) -> usize {
        let rv = self.resolved_for_tab(pane, idx);
        let tile_w = (rv.icon_size as f32 + 44.0) * 1.02;
        let avail = self.central_width_estimate();
        ((avail / tile_w).floor() as usize).max(1)
    }

    fn central_width_estimate(&self) -> f32 {
        let screen: f32 = 1200.0;
        let side: f32 = if self.sidebar_open { 220.0 } else { 0.0 };
        let insp: f32 = if self.inspector_open { 310.0 } else { 0.0 };
        let panes: f32 = if self.dual { 2.0 } else { 1.0 };
        ((screen - side - insp - 48.0) / panes).max(240.0_f32)
    }

    // -----------------------------------------------------------------------
    // eframe glue
    // -----------------------------------------------------------------------

    fn drain_actions(&mut self, ctx: &Context) {
        let mut guard = 0;
        while let Some(action) = self.pending_actions.pop_front() {
            guard += 1;
            if guard > 64 {
                break;
            }
            self.run_action(action, ctx);
        }
    }
}

impl eframe::App for FilezApp {
    fn update(&mut self, ctx: &Context, _frame: &mut eframe::Frame) {
        self.frame_count += 1;
        let now = self.now();
        self.apply_theme_if_needed(ctx);
        self.poll_background(ctx, now);
        self.handle_keys(ctx);
        self.drain_actions(ctx);
        self.ensure_git_for_visible_tabs();
        self.sync_watcher(ctx, now);
        self.update_title(ctx);

        // Draw the frame.
        panels::top_bar(ctx, self);
        panels::status_bar(ctx, self);
        if self.sidebar_open {
            panels::sidebar(ctx, self);
        }
        if self.inspector_open {
            panels::inspector(ctx, self);
        }
        panels::central(ctx, self);

        // OS drag-and-drop from Explorer/Finder/Desktop into the active pane.
        let dropped: Vec<PathBuf> = ctx.input(|i| i.raw.dropped_files.iter().filter_map(|f| f.path.clone()).collect());
        if !dropped.is_empty() {
            let pane = self.active_pane;
            let dest = self.tab_at(pane, self.panes[pane].active).cwd.clone();
            let position = ctx.pointer_interact_pos().unwrap_or_else(|| ctx.screen_rect().center());
            self.drop_menu = Some(DropMenu { sources: dropped, destination: dest, position });
        }

        overlays::show(ctx, self);
        views::show_drag_preview(ctx, self);
        panels::show_drop_menu(ctx, self);
        self.drain_actions(ctx);

        // Keep polling animations alive.
        let busy = self.transfers.active_count() > 0
            || !self.size_inflight.is_empty()
            || self.index.is_scanning()
            || self.treemap.scanning
            || !self.pending_actions.is_empty()
            || matches!(&self.overlay, Some(Overlay::Duplicates(d)) if d.phase == DupPhase::Running)
            || self.thumbs.has_pending();
        if busy {
            ctx.request_repaint_after(Duration::from_millis(90));
        }
        if ctx.input(|i| i.viewport().close_requested()) && !self.persist_done {
            self.persist();
        }
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        if !self.persist_done {
            self.persist();
        }
    }
}

impl FilezApp {
    pub fn active_tab_mut(&mut self) -> &mut Tab {
        let p = self.active_pane;
        self.panes[p].tab_mut()
    }

    pub fn close_overlay(&mut self) {
        self.overlay = None;
    }
}

// ---------------------------------------------------------------------------
// Duplicate scanning worker
// ---------------------------------------------------------------------------

fn fnv1a_file(path: &Path, cancel: &AtomicBool) -> Option<u64> {
    use std::io::Read;
    let mut f = fs::File::open(path).ok()?;
    let mut hash: u64 = 0xcbf29ce484222325;
    let mut buf = [0u8; 64 * 1024];
    loop {
        if cancel.load(Ordering::Relaxed) {
            return None;
        }
        let n = f.read(&mut buf).ok()?;
        if n == 0 {
            break;
        }
        for b in &buf[..n] {
            hash ^= *b as u64;
            hash = hash.wrapping_mul(0x100000001b3);
        }
    }
    Some(hash)
}

fn dup_skip_dir(name: &str) -> bool {
    matches!(name, ".git" | "node_modules" | "target" | ".cache" | "venv" | ".venv" | "__pycache__" | ".hg" | ".svn" | "dist" | "build" | ".next" | ".gradle")
}

fn dup_scan(root: &Path, cancel: &Arc<AtomicBool>, tx: &Sender<DupMsg>) {
    use std::collections::HashMap as Map;
    let mut by_size: Map<u64, Vec<PathBuf>> = Map::new();
    let mut scanned = 0usize;
    let walker = walkdir::WalkDir::new(root).follow_links(false).into_iter().filter_entry(|e| {
        if e.depth() == 0 {
            return true;
        }
        let name = e.file_name().to_string_lossy();
        if e.file_type().is_dir() {
            !dup_skip_dir(&name) && !name.starts_with('.')
        } else {
            true
        }
    });
    for entry in walker.flatten() {
        if cancel.load(Ordering::Relaxed) {
            return;
        }
        if !entry.file_type().is_file() {
            continue;
        }
        let name = entry.file_name().to_string_lossy();
        if name.starts_with('.') {
            continue;
        }
        let Ok(meta) = entry.metadata() else { continue };
        let size = meta.len();
        if size == 0 {
            continue;
        }
        scanned += 1;
        if scanned.is_multiple_of(200) {
            let _ = tx.send(DupMsg::Progress { scanned, hashed: 0 });
        }
        by_size.entry(size).or_default().push(entry.path().to_path_buf());
    }
    // Only sizes with more than one file can contain duplicates.
    let mut candidates: Vec<(u64, PathBuf)> = Vec::new();
    for (size, paths) in &by_size {
        if paths.len() > 1 {
            for p in paths {
                candidates.push((*size, p.clone()));
            }
        }
    }
    candidates.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
    let mut groups: Map<(u64, u64), Vec<PathBuf>> = Map::new();
    let mut hashed = 0usize;
    for (size, path) in candidates {
        if cancel.load(Ordering::Relaxed) {
            return;
        }
        if let Some(h) = fnv1a_file(&path, cancel) {
            groups.entry((size, h)).or_default().push(path);
            hashed += 1;
            if hashed.is_multiple_of(25) {
                let _ = tx.send(DupMsg::Progress { scanned, hashed });
            }
        }
    }
    let mut out: Vec<Vec<PathBuf>> = groups.into_values().filter(|g| g.len() > 1).collect();
    out.sort_by(|a, b| {
        let sa: u64 = a.first().and_then(|p| fs::metadata(p).ok()).map(|m| m.len()).unwrap_or(0);
        let sb: u64 = b.first().and_then(|p| fs::metadata(p).ok()).map(|m| m.len()).unwrap_or(0);
        sb.cmp(&sa).then_with(|| a.cmp(b))
    });
    for g in out {
        if cancel.load(Ordering::Relaxed) {
            return;
        }
        if tx.send(DupMsg::Group(g)).is_err() {
            return;
        }
    }
    let _ = tx.send(DupMsg::Progress { scanned, hashed });
    let _ = tx.send(DupMsg::Done);
}
