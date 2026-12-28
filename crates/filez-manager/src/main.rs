//! `filez-manager` — command line entry point for the FileZ Manager desktop app
//! and its terminal helpers (search, theme listing, index rebuilding).

use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Duration;

use clap::{Parser, ValueEnum};
use filez_core::prefs::{AppPaths, ViewMode};
use filez_core::search::{self, IndexState, SearchIndex, SearchQuery};
use filez_core::theme;
use filez_core::util;

use filez_gui::LaunchOptions;

#[derive(Parser, Debug)]
#[command(
    name = "filez-manager",
    version,
    about = "FileZ Manager — a fast, keyboard-first, native file manager for Linux",
    long_about = "FileZ Manager is a dual-pane, keyboard-first file manager rebuilt for Linux in Rust.\n\n\
Run without arguments to open the window in your home folder. Pass a folder to start there, \
or use --search with --print to query the file index from a terminal."
)]
struct Cli {
    /// Folder to open (defaults to the last visited folder or home)
    #[arg(value_name = "PATH")]
    path: Option<PathBuf>,

    /// Search for files; opens the window on the search results (with --print, prints them)
    #[arg(short = 's', long, value_name = "QUERY")]
    search: Option<String>,

    /// Print search results to stdout instead of opening the window (implies terminal search)
    #[arg(long)]
    print: bool,

    /// Maximum number of results to print in terminal search mode
    #[arg(long, value_name = "N", default_value_t = 50)]
    limit: usize,

    /// Rebuild the search index before searching or launching the window
    #[arg(long)]
    rebuild_index: bool,

    /// List available themes (bundled and user-installed) and exit
    #[arg(long)]
    list_themes: bool,

    /// Initial view mode for the window
    #[arg(long, value_enum, value_name = "VIEW")]
    view: Option<ViewArg>,

    /// Open a new tab per extra path (used by desktop file managers)
    #[arg(long, hide = true)]
    noop: bool,
}

#[derive(Clone, Copy, Debug, ValueEnum)]
enum ViewArg {
    Icons,
    List,
    Columns,
    Gallery,
    #[value(name = "disk-usage", alias = "disk_usage", alias = "disk")]
    DiskUsage,
}

impl From<ViewArg> for ViewMode {
    fn from(v: ViewArg) -> Self {
        match v {
            ViewArg::Icons => ViewMode::Icons,
            ViewArg::List => ViewMode::List,
            ViewArg::Columns => ViewMode::Columns,
            ViewArg::Gallery => ViewMode::Gallery,
            ViewArg::DiskUsage => ViewMode::DiskUsage,
        }
    }
}

/// Print a line to stdout. A closed pipe (for example `filez-manager --list-themes | head`)
/// ends the process quietly instead of panicking inside the standard print macro.
macro_rules! outln {
    ($($arg:tt)*) => {{
        use std::io::Write as _;
        let mut out = std::io::stdout().lock();
        if let Err(err) = writeln!(out, $($arg)*) {
            if err.kind() == std::io::ErrorKind::BrokenPipe {
                std::process::exit(0);
            }
            eprintln!("filez-manager: couldn't write to stdout: {err}");
            std::process::exit(1);
        }
    }};
}

fn main() -> ExitCode {
    let cli = Cli::parse();

    if cli.list_themes {
        return list_themes();
    }

    let wants_terminal = cli.print || (cli.search.is_some() && !gui_available());
    if wants_terminal {
        if cli.search.is_none() {
            eprintln!("filez-manager: --print needs a query, for example: filez-manager -s report --print");
            return ExitCode::from(2);
        }
        return terminal_search(&cli);
    }

    if !gui_available() {
        if cli.search.is_some() || cli.path.is_some() {
            eprintln!(
                "filez-manager: no display server detected (neither DISPLAY nor WAYLAND_DISPLAY is set).\n\
                 Use `filez-manager -s \"QUERY\" --print` for a terminal search, or `filez-manager --list-themes`."
            );
            return ExitCode::from(1);
        }
        eprintln!(
            "filez-manager: no display server detected (neither DISPLAY nor WAYLAND_DISPLAY is set).\n\
             This is a desktop application; run it inside a graphical session."
        );
        return ExitCode::from(1);
    }

    let options = LaunchOptions {
        path: cli.path.clone(),
        search: cli.search.clone(),
        rebuild_index: cli.rebuild_index,
        view: cli.view.map(ViewMode::from),
    };
    match filez_gui::run(options) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("filez-manager: failed to launch the window: {e}");
            ExitCode::from(1)
        }
    }
}

fn gui_available() -> bool {
    if cfg!(not(target_os = "linux")) {
        return true;
    }
    let has = |key: &str| std::env::var_os(key).map(|v| !v.is_empty()).unwrap_or(false);
    has("DISPLAY") || has("WAYLAND_DISPLAY") || has("FILEZ_MANAGER_FORCE_GUI")
}

fn list_themes() -> ExitCode {
    let paths = AppPaths::discover();
    let catalog = theme::catalog(&paths.themes_dir());
    outln!("FileZ Manager themes ({} installed + System)\n", catalog.len());
    outln!("{:<26} {:<24} {}", "ID", "NAME", "DESCRIPTION");
    outln!("{:<26} {:<24} {}", "-".repeat(26), "-".repeat(24), "-".repeat(11));
    outln!(
        "{:<26} {:<24} {}",
        "system", "System", "Follows the dark/light desktop palette"
    );
    for t in &catalog {
        outln!("{:<26} {:<24} {}", t.id, t.name, t.comment);
    }
    if catalog.iter().all(|t| !t.id.is_empty()) {
        outln!("\nDrop custom theme JSON files into {}", util::display_path(&paths.themes_dir()));
    }
    ExitCode::SUCCESS
}

fn ensure_index(index: &SearchIndex, rebuild: bool) -> Result<usize, String> {
    let status = index.status();
    let needs_build = rebuild || index.doc_count() == 0;
    if needs_build {
        let roots = search::default_roots();
        if roots.is_empty() {
            return Err("no home folder to index".into());
        }
        eprintln!("Building search index ({} folder{})…", roots.len(), if roots.len() == 1 { "" } else { "s" });
        index.start_scan(roots);
    } else if status.state == IndexState::Loading && !index.is_scanning() {
        // Snapshot missing and nothing loaded: build from scratch.
        let roots = search::default_roots();
        if !roots.is_empty() {
            index.start_scan(roots);
        }
    }
    if index.is_scanning() || needs_build {
        let st = index.wait_ready(Duration::from_secs(600));
        if st.state == IndexState::Scanning {
            index.cancel();
            return Err("index build timed out".into());
        }
        if let Some(err) = st.error {
            return Err(format!("index build failed: {err}"));
        }
    }
    Ok(index.doc_count())
}

fn terminal_search(cli: &Cli) -> ExitCode {
    let raw = cli.search.clone().unwrap_or_default();
    let query = SearchQuery::parse(&raw);
    if query.is_empty() {
        eprintln!("filez-manager: enter a non-empty search query");
        return ExitCode::from(2);
    }
    let paths = AppPaths::discover();
    let index = SearchIndex::open(Some(paths.index_file()));
    let count = match ensure_index(&index, cli.rebuild_index) {
        Ok(n) => n,
        Err(e) => {
            eprintln!("filez-manager: {e}");
            return ExitCode::from(1);
        }
    };
    if count == 0 {
        eprintln!("filez-manager: the search index is empty (looked in your home folder)");
    }

    let root = cli.path.as_ref().map(|p| util::clean_path(&util::expand_tilde(&p.to_string_lossy())));
    let limit = cli.limit.max(1);
    let docs = index.search(&query, root.as_deref(), limit);
    let total_bytes = search::total_size(&docs);

    let scope = root.as_ref().map(|p| format!(" in {}", p.display())).unwrap_or_default();
    outln!(
        "Search “{}”{scope}: {} result{} · {} (index: {} files, limit {})",
        raw.trim(),
        docs.len(),
        if docs.len() == 1 { "" } else { "s" },
        util::human_size(total_bytes),
        count,
        limit,
    );
    if !query.interpretation.trim().is_empty() {
        outln!("Interpreted as: {}", query.interpretation);
    }
    for w in &query.errors {
        outln!("Note: {w}");
    }
    outln!();
    if docs.is_empty() {
        outln!("No matches. Try broader words, or run with --rebuild-index if files changed recently.");
        return ExitCode::SUCCESS;
    }
    outln!("{:<5} {:<10} {:<16} {}", "TYPE", "SIZE", "MODIFIED", "PATH");
    outln!("{:<5} {:<10} {:<16} {}", "-".repeat(5), "-".repeat(10), "-".repeat(16), "-".repeat(4));
    for d in &docs {
        let kind = if d.is_dir { "dir" } else { d.kind.label() };
        let size = if d.is_dir { "—".to_string() } else { util::human_size(d.size) };
        let modified = util::format_modified(d.modified.map(util::from_unix_secs));
        let shown = d.path.display().to_string();
        outln!("{:<5} {:<10} {:<16} {}", kind, size, modified, shown);
    }
    if docs.len() == limit {
        outln!("\nShowing the first {limit} result{} — raise --limit for more.", if limit == 1 { "" } else { "s" });
    }
    ExitCode::SUCCESS
}
