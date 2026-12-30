<p align="center">
  <img src="packaging/filez-manager.png" alt="FileZ Manager icon" width="180">
</p>

# FileZ Manager for Linux

A fast, keyboard-first, native file manager for Linux, written in **Rust**.

FileZ Manager is a native implementation rather than a wrapper. It offers
five Finder-style views, dual panes, a command palette, plain-English search,
real folder sizes, a treemap disk-usage map, a background transfer queue with
conflicts and pause/resume, safe undo, a Freedesktop trash, Quick Look
previews, batch rename, duplicate finding and bundled themes — implemented as
a native GPU-painted desktop app with no GTK/Qt/web runtime.

```
crates/
  filez-core/     pure engine: model, sorting, search index, transfers, trash,
                  undo history, previews, archives, themes, treemap, git status
  filez-gui/      native egui/eframe desktop UI (glow, X11 + Wayland)
  filez-manager/  `filez-manager` binary: CLI + GUI launcher
```

## Screenshots

### Dual-pane list view

![FileZ Manager showing two list panes and the inspector](assets/screenshots/dual-pane-list.png)

### Icon view

![FileZ Manager showing folders in icon view](assets/screenshots/icon-view.png)

### Transfer queue

![Transfer queue with progress, pause and cancel controls](assets/screenshots/transfer-queue.png)

### Trash

![Trash window with restore and delete controls](assets/screenshots/trash.png)

### Appearance settings

![Settings window showing available themes](assets/screenshots/settings.png)

## Highlights

- **Five views** — Icons, List, Columns, Gallery and Disk Usage (a squarified
  treemap), one shortcut apart (`Ctrl+1` … `Ctrl+5`). Per-folder view, sort
  and icon-size overrides are remembered.
- **Dual panes & tabs** — toggle a second pane (`Ctrl+\`), open tabs
  (`Ctrl+T`), drag files onto a tab or into the other pane to copy them (hold
  `Shift` to move), jump to a location with `Ctrl+L`, and save whole dual-pane
  sessions as named workspaces. Files dropped from other applications copy
  into the active pane.
- **Command palette** — `Ctrl+K` fuzzy-searches every command, saved search,
  workspace and recent folder; arrow keys move, `Enter` runs.
- **Search that keeps up** — a background index of your home folder (and
  removable volumes), incremental live results, plain-English query rewriting
  and a structured query language (see below). Save searches to the sidebar.
- **Quick Look** — `Space` previews the selected file from anywhere (rendered
  Markdown, syntax-highlighted code, JSON, CSV tables, images, archive
  contents and file metadata) without leaving the folder. Arrow keys step
  through neighbouring files.
- **File operations you can trust** — copy, cut, paste, duplicate and move are
  queued in the background with progress, per-job pause/resume, cancel and
  conflict handling (replace, keep both, skip). Optional byte verification.
  Completed copy/move/rename/trash operations are logged so `Ctrl+Z` can undo
  them with snapshot-based safety checks.
- **Real trash** — Freedesktop.org `files/` + `info/` `.trashinfo` trash with
  restore, purge, select-all, empty and undo. Permanent delete requires
  confirmation.
- **Folder sizes** — shown in List columns and the inspector, computed
  asynchronously and refreshed as the folder changes.
- **Built for people who build things** — read-only Git status badges for
  changed files in repositories, "Open Terminal Here" with detection of common
  Linux terminals (respects `$TERMINAL`), "Open in Editor" (`$VISUAL`/`$EDITOR`,
  falling back to the desktop opener) and an inspector with metadata and
  available project scripts.
- **Disk-usage and cleanup tools** — the treemap view zooms into folders, and
  Duplicate Finder scans by size then content hash, showing reclaimable space
  so you can move selected copies to Trash.
- **Archives** - browse ZIP, tar and tar.gz contents, preview entries, extract
  safely (traversal-proof, never recreates symlinks), and compress to ZIP.
  `Enter` or double-click on a supported archive opens the built-in browser;
  `Enter` again extracts it into the current folder. "Open" in the context
  menu still hands the file to the desktop's default application.
- **Batch rename** - find/replace (plain or regex), case conversion,
  prefix/suffix and numbering with a live conflict-checked preview. The Find
  field is focused on open, `Tab` moves between fields and `Enter` applies
  when every row is ready.
- **Themes** — 17 bundled themes from the original project plus a System
  theme that follows dark/light appearance. Drop custom theme JSON files in
  the config `themes/` folder and reload them in Settings.
- **Keyboard first** — type-to-select in any folder, multi-select with
  Ctrl/Shift, full menu/context-menu parity, and an F1 shortcut reference.

## Prebuilt packages

Tagged releases are published on the
[GitLab releases page](https://gitlab.com/lzzed07/filez-manager/-/releases) and
the [GitHub releases page](https://github.com/lordzed/filez-manager/releases).
The pipelines in `.gitlab-ci.yml` and `.github/workflows/release.yml` build a
single Linux x86_64 AppImage on hosted Linux runners:

- **Linux x86_64 AppImage**: `filez.v<version>-linux-x86_64.AppImage` — run
  `chmod +x filez.v*-linux-x86_64.AppImage`, then launch it from an X11 or
  Wayland desktop with OpenGL. It is built on Debian Bookworm, so it needs
  glibc 2.36 or newer on the target system.

Pushing a version tag (for example `git tag v0.1.12 && git push origin v0.1.12`)
runs the Linux AppImage builds and creates the releases automatically; branch
pushes do not start a release pipeline.

## Building

Requirements: a stable Rust toolchain (edition 2021; tested with Rust 1.100)
and a C linker. On Debian/Ubuntu:

```sh
sudo apt install build-essential
# plus a working X11 or Wayland desktop with OpenGL for the window
```

Build and run from source:

```sh
cargo run --release -p filez-manager            # open in your home folder
cargo run --release -p filez-manager -- ~/Downloads
cargo run --release -p filez-manager -- --view disk-usage ~/Pictures
```

Release binary: `target/release/filez-manager`.

### Install the desktop launcher

```sh
sh packaging/install.sh            # or chmod +x packaging/install.sh first
# system-wide:
PREFIX=/usr/local sudo sh packaging/install.sh
```

The script checks for Cargo, builds the release binary and uses `install -D`
to copy it to `$PREFIX/bin`, the desktop entry to
`$PREFIX/share/applications` (registered for folders via `inode/directory`),
the AppStream metadata to `$PREFIX/share/metainfo`, and the PNG icon set (16×16 through 1024×1024) to
`$PREFIX/share/icons/hicolor/<size>x<size>/apps`. It then refreshes the
desktop/icon caches when those tools exist. `DESTDIR` is supported for
distribution packaging (for example `DESTDIR=/tmp/stage PREFIX=/usr sh
packaging/install.sh`).

## Command line

```text
filez-manager [OPTIONS] [PATH]

  PATH                    Folder to open (defaults to last visited or home)
  -s, --search <QUERY>    Search; opens results in the window, or prints with --print
      --print             Print results to stdout instead of opening a window
      --limit <N>         Maximum results to print (default 50)
      --rebuild-index     Rebuild the search index first
      --list-themes       List bundled and user-installed themes
      --view <VIEW>       icons | list | columns | gallery | disk-usage
  -h, --help              Show help
  -V, --version           Show version
```

Examples:

```sh
filez-manager --list-themes
filez-manager -s "report" --print --limit 20
filez-manager -s "ext:csv size:>1mb modified:thisweek" --print
filez-manager -s "ext:png" --print ~/Pictures   # restrict the index search to a folder
filez-manager --view gallery ~/Pictures
```

`--print` (or running `-s` without a display server) uses the terminal search
mode: it builds the index if needed, runs the query and prints a table of
results. The index is cached at `$XDG_CACHE_HOME/filez-manager/index.json.gz`.
Closing the pipe early (for example `filez-manager --list-themes | head`) ends
the command quietly with exit status 0.

## Search syntax

Terms are whitespace separated; quotes and backslashes work.

| Example | Meaning |
|---|---|
| `invoice report` | name contains all terms |
| `-draft` | name must not contain the term |
| `ext:pdf,png` | extension filter |
| `kind:image,pdf` | kind filter (folder, document, pdf, text, image, video, audio, archive, code, spreadsheet, presentation, book, font, executable, data, other) |
| `size:>10mb`, `size:1mb..1gb`, `size:<=500kb` | size range |
| `modified:today`, `modified:lastweek` | modification date |
| `modified:2026-01-01..2026-02-01`, `modified:>2026-01-01` | date range / after |
| `regex:^IMG_\d+` | regular expression on the file name |
| `content:invoice` | file text contains the term (read on demand) |
| `in:~/Projects` | restrict to a folder |
| `is:folder`, `is:file` | item type |

Plain English is translated before parsing — for example
`pdfs from last week bigger than 10mb about invoices` becomes
`kind:pdf`, `modified:lastweek`, `size:>10mb` and `content:invoices`. The query
result and any parsing notes are shown in the status line, and the same
translation is reported by `--print`.

## Keyboard shortcuts

On Linux the primary modifier is `Ctrl`. `F1` inside the app shows the full
reference generated from the same command table.

| Shortcut | Action |
|---|---|
| `Ctrl+K` | Command palette |
| `Ctrl+F` / `Ctrl+L` | Focus search / edit location |
| Arrows, `Home`, `End`, `Page Up/Down` | Move cursor (grid-aware in Icons view) |
| `Shift` + arrows, `Ctrl` + click | Extend selection / add to selection |
| Type a name | Type-ahead jump; `Esc` clears |
| `Enter` / `Backspace` | Open selected / enclosing folder |
| `Alt+Left` / `Alt+Right` / `Alt+Up` | Back / Forward / Enclosing folder |
| `Space` | Quick Look (`Esc` or `Space` closes) |
| `F2` / `Shift+F2` | Rename / Batch Rename |
| `Ctrl+C`, `Ctrl+X`, `Ctrl+V`, `Ctrl+D` | Copy, Cut, Paste, Duplicate |
| Drag onto a tab or pane / `Shift` + drag | Copy / move files |
| `Delete` / `Shift+Delete` | Move to Trash / Delete permanently |
| `Ctrl+Z` | Undo last operation |
| `Ctrl+Shift+N` | New folder |
| `Ctrl+1` … `Ctrl+5` | Icons, List, Columns, Gallery, Disk Usage |
| `Ctrl+\` | Toggle dual pane |
| `Ctrl+T`, `Ctrl+W`, `Ctrl+Tab`, `Ctrl+Shift+Tab` | Tabs |
| `Ctrl+H`, `Ctrl+I`, `Ctrl+Shift+S` | Hidden files, inspector, folder sizes |
| `Ctrl+=`, `Ctrl+-`, `Ctrl+0` | Zoom in, out, reset |
| `Ctrl+A`, `Ctrl+Shift+A` | Select all, invert selection |
| `Ctrl+Shift+C`, `Ctrl+Shift+F` | Copy path, toggle favorite |
| `Ctrl+,` / `F1` / `F5` | Settings / shortcuts / refresh |

## Where data lives

FileZ Manager follows the XDG base directories on Linux:

| Path | Contents |
|---|---|
| `$XDG_CONFIG_HOME/filez-manager/` (`~/.config/filez-manager`) | `prefs.json`, `history.json` (undo log + snapshots), `session.json`, `themes/` |
| `$XDG_CACHE_HOME/filez-manager/` (`~/.cache/filez-manager`) | `index.json.gz` search snapshot |
| `$XDG_DATA_HOME/Trash` (`~/.local/share/Trash`) | Freedesktop trash (`files/`, `info/`) |
| `$XDG_DATA_HOME/filez-manager/` | reserved application data dir |

For portable or test use, `FILEZ_MANAGER_CONFIG_DIR`, `FILEZ_MANAGER_CACHE_DIR`
and `FILEZ_MANAGER_DATA_DIR` override each location. Settings offers buttons
to clear thumbnails, recent folders and history, rebuild the index, open the
trash and launch duplicate finding.

## Platform support and current limitations

- **Target platform is Linux** (X11 and Wayland via `eframe`/`winit` + OpenGL;
  no GTK or Qt). The code also compiles and runs on Windows for development
  convenience, which is how the GUI was smoke-tested.
- This repository was developed on Windows and cross-compiled with
  `cargo check --workspace --target x86_64-unknown-linux-gnu` (it passes with
  zero warnings). The Linux AppImage is built and inspected in CI, but neither
  the AppImage nor the desktop launcher or `install.sh` have been run inside a
  Linux desktop session by the maintainer; treat first-run desktop details as
  needing a real Linux verification pass.
- This is **not full parity** with the Swift macOS app. Implemented scope is
  described above. Not implemented:
  - Spotlight/macOS-only metadata queries (`camera:`, `width:`, `duration:`)
    and Finder tags;
  - macOS Quick Look plugins and rich native previews for PDF, Office,
    e-books, 3D models, fonts, notebooks, HAR/SQLite/Parquet/etc. (Linux
    previews cover text/code, Markdown, JSON, CSV, images, SVG, archive
    listing, and metadata for other types);
  - encrypted SQLCipher index (the index here is a local gzip JSON snapshot),
    Sparkle-style auto-update, iCloud sync, Shortcuts/Automator actions and
    Finder extensions;
  - archive formats beyond ZIP/tar/tar.gz, and archive creation beyond ZIP.
- Scripts listed in the inspector are shown and can be run in a terminal;
  they are never executed directly by the GUI.
- A few secondary surfaces are pointer-driven: theme cards in Settings,
  duplicate-finder checkboxes and the per-job controls in the transfer queue.
  Core navigation, search, selection, file operations, dialogs, archive
  browsing and batch rename are keyboard-operable.
- Search-index contents depend on permissions; unreadable folders are skipped
  and the index is rebuilt on demand from the Settings or CLI.
- `Ctrl+Shift+Z` redo is intentionally not implemented; the history overlay
  can undo the most recent undoable operation only.

## Testing

```sh
cargo test -p filez-core       # 95 headless engine tests
cargo check --workspace         # host build
cargo check --workspace --target x86_64-unknown-linux-gnu   # Linux target
cargo build --release -p filez-manager
```

`filez-core` tests cover sorting, path handling, trash round-trips, transfer
queue pause/cancel/conflict/verify, undo history, search parsing/indexing,
archive safety, batch rename plans, treemap layout, themes, previews, git
status and XDG directory parsing - all without a display server. Snapshot
tests include a filename that is not valid Unicode, which previously aborted
index saving; native paths now survive the gzip JSON snapshot round-trip.

On the Windows development host the GUI was smoke-tested end to end with
real pointer and keyboard automation: new folder and new file dialogs, F2
rename with the stem preselected, trash and `Ctrl+Z` restore, copy/paste with
the Keep Both conflict default, ZIP compression, opening the archive browser
with `Enter`, extracting and undoing the extraction, batch rename with live
preview, duplicate finding (`Keep First Only` → `Move Selected to Trash` →
`Ctrl+Z`), Trash restore followed by `Delete Permanently` confirmed with
`Enter`, switching appearance and themes through the Settings cards, all five
views, and the palette, Quick Look, Settings, Shortcuts, Trash, History and
Transfer Queue overlays. Those runs surfaced and fixed several defects:

- `Ctrl+C`/`Ctrl+X`/`Ctrl+V` arrived as clipboard events rather than key
  presses, so copy, cut and paste were wired to those events.
- Selected segments, primary buttons, accent chips and checkbox ticks used the
  on-selection text colour on top of the accent colour, which was unreadable
  for derived themes (near-white accent in dark mode, deep accent in light
  mode). `ThemePalette::accent_text` now picks the readable foreground for the
  accent itself; a test checks at least 4.5:1 contrast for every bundled theme
  in both appearances.
- The Trash overlay kept showing a restored item because its refresh call ran
  while the overlay was temporarily taken out of the app state; it now updates
  its item list directly.
- `Enter` in a confirm dialog opened on top of an overlay (for example
  `Delete Permanently` in Trash) was swallowed by the overlay's modal shell;
  the overlay now leaves `Enter` to the dialog on top.

The Linux build is cross-checked with `cargo check` and release-compiled but
was not run inside a Linux desktop session here.

## Architecture notes

- `filez-core` has no UI dependency. Every user-visible action in the GUI
  funnels through one `Action` enum so menus, shortcuts, context menus and the
  command palette share a single implementation.
- The GUI is custom-painted with `egui`/`eframe 0.31`: icons are vector paths
  drawn at runtime, dialogs and overlays are modal areas, and the layout uses
  the bundled theme palettes for chrome, selection, alternating rows and text.
- Long-running work (index scan, folder sizes, treemap scan, duplicate hash
  scan, copy/move jobs, thumbnails) runs on background threads and reports
  back over channels polled from the UI loop.
- Undo history uses a two-phase apply with on-disk snapshots and validation,
  and Git commands run read-only with optional locks, fsmonitor and hooks
  disabled.

## Credits and licence

MIT — see [LICENSE](LICENSE).
FileZ Manager © 2026 FileZ Manager contributors. Bundled themes and
other third-party components are credited in
[THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md).
