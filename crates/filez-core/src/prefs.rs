//! Preferences, persistent folder view settings, workspaces and app paths.

use crate::frecency::Frecency;
use crate::model::{SortKey, SortSpec};
use crate::util::now_unix;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ViewMode {
    Icons,
    #[default]
    List,
    Columns,
    Gallery,
    DiskUsage,
}

impl ViewMode {
    pub const ALL: [ViewMode; 5] = [
        ViewMode::Icons,
        ViewMode::List,
        ViewMode::Columns,
        ViewMode::Gallery,
        ViewMode::DiskUsage,
    ];

    pub fn label(self) -> &'static str {
        match self {
            ViewMode::Icons => "Icons",
            ViewMode::List => "List",
            ViewMode::Columns => "Columns",
            ViewMode::Gallery => "Gallery",
            ViewMode::DiskUsage => "Disk Usage",
        }
    }

    pub fn shortcut(self) -> &'static str {
        match self {
            ViewMode::Icons => "Ctrl+1",
            ViewMode::List => "Ctrl+2",
            ViewMode::Columns => "Ctrl+3",
            ViewMode::Gallery => "Ctrl+4",
            ViewMode::DiskUsage => "Ctrl+5",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RowDensity {
    Compact,
    #[default]
    Regular,
    Comfortable,
}

impl RowDensity {
    pub const ALL: [RowDensity; 3] = [RowDensity::Compact, RowDensity::Regular, RowDensity::Comfortable];

    pub fn label(self) -> &'static str {
        match self {
            RowDensity::Compact => "Compact",
            RowDensity::Regular => "Regular",
            RowDensity::Comfortable => "Comfortable",
        }
    }

    pub fn row_height(self) -> f32 {
        match self {
            RowDensity::Compact => 22.0,
            RowDensity::Regular => 24.0,
            RowDensity::Comfortable => 34.0,
        }
    }

    pub fn tile_scale(self) -> f32 {
        match self {
            RowDensity::Compact => 0.86,
            RowDensity::Regular => 1.0,
            RowDensity::Comfortable => 1.16,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AppearancePref {
    System,
    Light,
    Dark,
}

impl AppearancePref {
    pub const ALL: [AppearancePref; 3] = [AppearancePref::System, AppearancePref::Light, AppearancePref::Dark];

    pub fn label(self) -> &'static str {
        match self {
            AppearancePref::System => "System",
            AppearancePref::Light => "Light",
            AppearancePref::Dark => "Dark",
        }
    }

    pub fn is_dark(self, system_dark: bool) -> bool {
        match self {
            AppearancePref::System => system_dark,
            AppearancePref::Light => false,
            AppearancePref::Dark => true,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedSearch {
    pub name: String,
    pub query: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct FolderView {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub view: Option<ViewMode>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sort: Option<SortSpec>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon_size: Option<u32>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Workspace {
    pub name: String,
    pub tabs: Vec<PathBuf>,
    #[serde(default)]
    pub active: usize,
    #[serde(default)]
    pub dual_pane: bool,
    #[serde(default)]
    pub secondary_tabs: Vec<PathBuf>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CloudAccount {
    pub id: String,
    pub display_name: String,
    pub provider: String,
    pub remote_name: String,
    pub root_location: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Prefs {
    pub theme: String,
    pub appearance: AppearancePref,
    pub tint_window: bool,
    pub view: ViewMode,
    pub default_sort: SortSpec,
    pub dual_pane: bool,
    pub hidden_files: bool,
    pub folder_sizes: bool,
    pub folders_first: bool,
    pub verify_copies: bool,
    pub show_git: bool,
    pub inspector_open: bool,
    /// Whether the Recent section is collapsed in the sidebar.
    pub recent_collapsed: bool,
    pub row_density: RowDensity,
    pub icon_size: u32,
    pub font_scale: f32,
    pub favorites: Vec<PathBuf>,
    /// Custom folders shown in the Places sidebar.
    #[serde(default)]
    pub custom_places: Vec<PathBuf>,
    /// macOS-style color tags keyed by cleaned file or folder path.
    #[serde(default)]
    pub color_tags: HashMap<String, String>,
    pub saved_searches: Vec<SavedSearch>,
    pub folder_views: HashMap<String, FolderView>,
    pub frecency: Frecency,
    pub workspaces: Vec<Workspace>,
    /// Non-secret rclone account metadata. Tokens stay in rclone configuration.
    #[serde(default)]
    pub cloud_accounts: Vec<CloudAccount>,
    pub last_dir: Option<PathBuf>,
}

impl Default for Prefs {
    fn default() -> Self {
        Self {
            theme: "system".into(),
            appearance: AppearancePref::System,
            tint_window: true,
            view: ViewMode::List,
            default_sort: SortSpec::default(),
            dual_pane: false,
            hidden_files: false,
            folder_sizes: true,
            folders_first: true,
            verify_copies: false,
            show_git: true,
            inspector_open: true,
            recent_collapsed: true,
            row_density: RowDensity::Regular,
            icon_size: 92,
            font_scale: 1.0,
            favorites: Vec::new(),
            custom_places: Vec::new(),
            color_tags: HashMap::new(),
            saved_searches: Vec::new(),
            folder_views: HashMap::new(),
            frecency: Frecency::default(),
            workspaces: Vec::new(),
            cloud_accounts: Vec::new(),
            last_dir: None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ResolvedView {
    pub view: ViewMode,
    pub sort: SortSpec,
    pub icon_size: u32,
    pub customized: bool,
}

impl Prefs {
    pub fn load(path: &Path) -> Self {
        match fs::read_to_string(path) {
            Ok(text) => match serde_json::from_str::<Prefs>(&text) {
                Ok(mut prefs) => {
                    prefs.sanitize();
                    prefs
                }
                Err(err) => {
                    eprintln!("filez-manager: ignoring unreadable preferences ({}): {err}", path.display());
                    Prefs::default()
                }
            },
            Err(_) => Prefs::default(),
        }
    }

    pub fn save(&self, path: &Path) -> io::Result<()> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let data = serde_json::to_vec_pretty(self).map_err(io::Error::other)?;
        let tmp = path.with_extension("json.tmp");
        fs::write(&tmp, data)?;
        fs::rename(&tmp, path)
    }

    fn sanitize(&mut self) {
        self.icon_size = self.icon_size.clamp(48, 256);
        if !self.font_scale.is_finite() {
            self.font_scale = 1.0;
        }
        self.font_scale = self.font_scale.clamp(0.8, 1.4);
        self.default_sort.folders_first = self.folders_first;
    }

    pub fn resolved_view(&self, path: &Path) -> ResolvedView {
        let key = path.to_string_lossy().to_string();
        let custom = self.folder_views.get(&key);
        let view = custom.and_then(|c| c.view).unwrap_or(self.view);
        let sort = custom.and_then(|c| c.sort).unwrap_or(self.default_sort);
        let icon_size = custom.and_then(|c| c.icon_size).unwrap_or(self.icon_size);
        ResolvedView { view, sort, icon_size, customized: custom.is_some() }
    }

    /// Persist a folder-specific override. Empty overrides are removed.
    pub fn set_folder_view(&mut self, path: &Path, patch: FolderView) {
        let key = path.to_string_lossy().to_string();
        let entry = self.folder_views.entry(key.clone()).or_default();
        if let Some(v) = patch.view {
            entry.view = Some(v);
        }
        if let Some(s) = patch.sort {
            entry.sort = Some(s);
        }
        if let Some(i) = patch.icon_size {
            entry.icon_size = Some(i.clamp(48, 256));
        }
        if entry.view.is_none() && entry.sort.is_none() && entry.icon_size.is_none() {
            self.folder_views.remove(&key);
        }
    }

    pub fn reset_folder_view(&mut self, path: &Path) {
        self.folder_views.remove(&path.to_string_lossy().to_string());
    }

    pub fn set_favorite(&mut self, path: &Path) {
        let path = PathBuf::from(crate::util::expand_clean(path));
        if !self.favorites.iter().any(|p| p == &path) {
            self.favorites.push(path);
        }
    }

    pub fn add_custom_place(&mut self, path: &Path) -> bool {
        let path = crate::util::clean_path(&crate::util::expand_tilde(&path.to_string_lossy()));
        if !path.is_dir() || self.custom_places.iter().any(|p| p == &path) {
            return false;
        }
        self.custom_places.push(path);
        true
    }

    pub fn remove_custom_place(&mut self, path: &Path) {
        let path = crate::util::clean_path(&crate::util::expand_tilde(&path.to_string_lossy()));
        self.custom_places.retain(|p| p != &path);
    }

    pub fn set_color_tag(&mut self, path: &Path, color: &str) {
        const ALLOWED: [&str; 7] = ["none", "red", "orange", "yellow", "green", "blue", "purple"];
        let key = crate::util::clean_path(path).to_string_lossy().to_string();
        if !ALLOWED.contains(&color) || color == "none" {
            self.color_tags.remove(&key);
        } else {
            self.color_tags.insert(key, color.to_string());
        }
    }

    pub fn color_tag(&self, path: &Path) -> Option<&str> {
        let key = crate::util::clean_path(path).to_string_lossy().to_string();
        self.color_tags.get(&key).map(String::as_str)
    }

    /// Move tags with renamed or moved files and folders, including descendants.
    /// Apply all pairs against the original paths so batch swaps work correctly.
    pub fn relocate_color_tags(&mut self, moves: &[(PathBuf, PathBuf)]) {
        let moves: Vec<_> = moves.iter()
            .map(|(from, to)| (crate::util::clean_path(from), crate::util::clean_path(to)))
            .collect();
        let mut relocated = Vec::new();
        self.color_tags.retain(|key, color| {
            let path = Path::new(key);
            let best = moves.iter()
                .filter_map(|(from, to)| path.strip_prefix(from).ok().map(|suffix| (from, to, suffix)))
                .max_by_key(|(from, _, _)| from.components().count());
            if let Some((_, to, suffix)) = best {
                let destination = if suffix.as_os_str().is_empty() { to.clone() } else { to.join(suffix) };
                relocated.push((destination.to_string_lossy().into_owned(), color.clone()));
                false
            } else {
                true
            }
        });
        self.color_tags.extend(relocated);
    }

    pub fn remove_favorite(&mut self, path: &Path) {
        let path = PathBuf::from(crate::util::expand_clean(path));
        self.favorites.retain(|p| p != &path);
    }

    pub fn is_favorite(&self, path: &Path) -> bool {
        let path = PathBuf::from(crate::util::expand_clean(path));
        self.favorites.iter().any(|p| p == &path)
    }

    pub fn record_visit(&mut self, path: &Path) {
        let path = crate::util::clean_path(path);
        let now = now_unix();
        self.frecency.record(&path, now);
        self.frecency.prune(now, 2000);
        self.last_dir = Some(path);
    }

    pub fn add_saved_search(&mut self, name: &str, query: &str) -> bool {
        let name = name.trim();
        let query = query.trim();
        if name.is_empty() || query.is_empty() {
            return false;
        }
        if let Some(existing) = self.saved_searches.iter_mut().find(|s| s.name == name) {
            existing.query = query.to_string();
        } else {
            self.saved_searches.push(SavedSearch { name: name.to_string(), query: query.to_string() });
        }
        true
    }

    pub fn upsert_cloud_account(&mut self, account: CloudAccount) -> bool {
        let id = account.id.trim();
        let remote = account.remote_name.trim();
        let provider = account.provider.trim().to_lowercase();
        if id.is_empty() || remote.is_empty() || !matches!(provider.as_str(), "google_drive" | "google_cloud_storage" | "mega" | "zoho_workdrive") {
            return false;
        }
        if let Some(existing) = self.cloud_accounts.iter_mut().find(|a| a.id == id) {
            *existing = account;
        } else {
            self.cloud_accounts.push(account);
        }
        true
    }

    pub fn remove_cloud_account(&mut self, id: &str) {
        self.cloud_accounts.retain(|a| a.id != id);
    }

    pub fn save_workspace(&mut self, workspace: Workspace) {
        let name = workspace.name.trim().to_string();
        if name.is_empty() {
            return;
        }
        let mut ws = workspace;
        ws.name = name;
        if let Some(existing) = self.workspaces.iter_mut().find(|w| w.name == ws.name) {
            *existing = ws;
        } else {
            self.workspaces.push(ws);
        }
    }

    /// Sort key usable in a search result list.
    pub fn search_sort(&self) -> SortSpec {
        SortSpec { key: SortKey::Relevance, descending: false, folders_first: self.folders_first }
    }
}

/// Filesystem locations owned by the app, overridable for portable use/tests.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AppPaths {
    pub config_dir: PathBuf,
    pub cache_dir: PathBuf,
    pub data_dir: PathBuf,
}

impl AppPaths {
    pub fn discover() -> Self {
        let env_dir = |key: &str| std::env::var_os(key).filter(|v| !v.is_empty()).map(PathBuf::from);
        let config_dir = env_dir("FILEZ_MANAGER_CONFIG_DIR")
            .or_else(|| dirs::config_dir().map(|d| d.join("filez-manager")))
            .unwrap_or_else(|| PathBuf::from(".filez-manager"));
        let cache_dir = env_dir("FILEZ_MANAGER_CACHE_DIR")
            .or_else(|| dirs::cache_dir().map(|d| d.join("filez-manager")))
            .unwrap_or_else(|| config_dir.join("cache"));
        let data_dir = env_dir("FILEZ_MANAGER_DATA_DIR")
            .or_else(|| dirs::data_dir().map(|d| d.join("filez-manager")))
            .unwrap_or_else(|| config_dir.join("data"));
        Self { config_dir, cache_dir, data_dir }
    }

    pub fn at(root: &Path) -> Self {
        Self {
            config_dir: root.join("config"),
            cache_dir: root.join("cache"),
            data_dir: root.join("data"),
        }
    }

    pub fn prefs_file(&self) -> PathBuf {
        self.config_dir.join("prefs.json")
    }

    pub fn history_file(&self) -> PathBuf {
        self.config_dir.join("history.json")
    }

    pub fn session_file(&self) -> PathBuf {
        self.config_dir.join("session.json")
    }

    pub fn themes_dir(&self) -> PathBuf {
        self.config_dir.join("themes")
    }

    pub fn index_file(&self) -> PathBuf {
        self.cache_dir.join("index.json.gz")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn relocating_tags_preserves_descendants_and_batch_swaps() {
        let mut prefs = Prefs::default();
        prefs.set_color_tag(Path::new("/a"), "red");
        prefs.set_color_tag(Path::new("/a/child.txt"), "green");
        prefs.set_color_tag(Path::new("/b"), "blue");
        prefs.set_color_tag(Path::new("/another"), "purple");

        prefs.relocate_color_tags(&[
            (PathBuf::from("/a"), PathBuf::from("/b")),
            (PathBuf::from("/b"), PathBuf::from("/a")),
        ]);

        assert_eq!(prefs.color_tag(Path::new("/a")), Some("blue"));
        assert_eq!(prefs.color_tag(Path::new("/b")), Some("red"));
        assert_eq!(prefs.color_tag(Path::new("/b/child.txt")), Some("green"));
        assert_eq!(prefs.color_tag(Path::new("/a/child.txt")), None);
        assert_eq!(prefs.color_tag(Path::new("/another")), Some("purple"));
    }

    #[test]
    fn prefs_roundtrip_and_folder_overrides() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("prefs.json");
        let mut prefs = Prefs {
            theme: "catppuccin".into(),
            view: ViewMode::Icons,
            default_sort: SortSpec::new(SortKey::Size).with_desc(true),
            hidden_files: true,
            ..Prefs::default()
        };
        prefs.favorites.push(PathBuf::from("/tmp/a"));
        prefs.set_color_tag(Path::new("/tmp/tagged"), "blue");
        prefs.set_folder_view(Path::new("/tmp/custom"), FolderView {
            view: Some(ViewMode::Gallery),
            sort: Some(SortSpec::new(SortKey::Modified)),
            icon_size: Some(128),
        });
        assert!(prefs.add_saved_search("Invoices", "kind:pdf invoice"));
        assert!(!prefs.add_saved_search("", "x"));
        prefs.save(&path).unwrap();

        let loaded = Prefs::load(&path);
        assert_eq!(loaded.theme, "catppuccin");
        assert_eq!(loaded.view, ViewMode::Icons);
        assert_eq!(loaded.default_sort, SortSpec::new(SortKey::Size).with_desc(true));
        assert!(loaded.hidden_files);
        assert_eq!(loaded.favorites, vec![PathBuf::from("/tmp/a")]);
        assert_eq!(loaded.color_tag(Path::new("/tmp/tagged")), Some("blue"));
        assert_eq!(loaded.saved_searches.len(), 1);
        assert_eq!(loaded.saved_searches[0].query, "kind:pdf invoice");

        let custom = loaded.resolved_view(Path::new("/tmp/custom"));
        assert_eq!(custom.view, ViewMode::Gallery);
        assert_eq!(custom.sort.key, SortKey::Modified);
        assert_eq!(custom.icon_size, 128);
        assert!(custom.customized);

        let plain = loaded.resolved_view(Path::new("/tmp/plain"));
        assert_eq!(plain.view, ViewMode::Icons);
        assert_eq!(plain.sort.key, SortKey::Size);
        assert!(!plain.customized);
    }

    #[test]
    fn custom_places_and_tags_roundtrip() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("prefs.json");
        let place = dir.path().join("Projects");
        fs::create_dir_all(&place).unwrap();
        let mut prefs = Prefs::default();
        assert!(prefs.add_custom_place(&place));
        prefs.set_color_tag(&place, "green");
        prefs.save(&path).unwrap();

        let loaded = Prefs::load(&path);
        assert_eq!(loaded.custom_places, vec![crate::util::clean_path(&place)]);
        assert_eq!(loaded.color_tag(&place), Some("green"));
    }

    #[test]
    fn cloud_accounts_roundtrip_without_secrets() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("prefs.json");
        let mut prefs = Prefs::default();
        assert!(prefs.upsert_cloud_account(CloudAccount {
            id: "gdrive-main".into(),
            display_name: "Google Drive".into(),
            provider: "google_drive".into(),
            remote_name: "gdrive".into(),
            root_location: Some("Team Drive".into()),
        }));
        prefs.save(&path).unwrap();
        let loaded = Prefs::load(&path);
        assert_eq!(loaded.cloud_accounts.len(), 1);
        assert_eq!(loaded.cloud_accounts[0].remote_name, "gdrive");
        assert_eq!(loaded.cloud_accounts[0].root_location.as_deref(), Some("Team Drive"));
    }

    #[test]
    fn resetting_and_sanitizing_prefs() {
        let mut prefs = Prefs::default();
        prefs.set_folder_view(Path::new("/x"), FolderView { view: Some(ViewMode::Columns), ..Default::default() });
        assert!(prefs.resolved_view(Path::new("/x")).customized);
        prefs.reset_folder_view(Path::new("/x"));
        assert!(!prefs.resolved_view(Path::new("/x")).customized);

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("bad.json");
        fs::write(&path, "{\"icon_size\": 5000, \"font_scale\": 99.0, \"view\": \"gallery\"}").unwrap();
        let loaded = Prefs::load(&path);
        assert_eq!(loaded.icon_size, 256);
        assert_eq!(loaded.font_scale, 1.4);
        assert_eq!(loaded.view, ViewMode::Gallery);
        // Corrupt file falls back to defaults quietly.
        fs::write(&path, "{ not json").unwrap();
        assert_eq!(Prefs::load(&path).view, ViewMode::List);
        assert_eq!(Prefs::load(&dir.path().join("missing.json")).theme, "system");
    }

    #[test]
    fn favorites_and_workspaces_dedupe() {
        let mut prefs = Prefs::default();
        let place_dir = tempfile::tempdir().unwrap();
        assert!(prefs.add_custom_place(place_dir.path()));
        assert!(!prefs.add_custom_place(place_dir.path()));
        assert_eq!(prefs.custom_places, vec![crate::util::clean_path(place_dir.path())]);
        prefs.remove_custom_place(place_dir.path());
        assert!(prefs.custom_places.is_empty());

        prefs.set_favorite(Path::new("/tmp/one"));
        prefs.set_favorite(Path::new("/tmp/one"));
        assert_eq!(prefs.favorites.len(), 1);
        prefs.remove_favorite(Path::new("/tmp/one"));
        assert!(prefs.favorites.is_empty());

        let ws = Workspace { name: "Build".into(), tabs: vec![PathBuf::from("/a")], active: 0, dual_pane: false, secondary_tabs: vec![] };
        prefs.save_workspace(ws.clone());
        prefs.save_workspace(Workspace { name: "Build".into(), tabs: vec![PathBuf::from("/b")], active: 0, dual_pane: false, secondary_tabs: vec![] });
        assert_eq!(prefs.workspaces.len(), 1);
        assert_eq!(prefs.workspaces[0].tabs, vec![PathBuf::from("/b")]);
    }
}
