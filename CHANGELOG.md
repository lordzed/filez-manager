# Changelog

All notable changes to FileZ Manager are documented here.

## [0.1.12] - 2026-12-30

### Fixed
- Changed the AppStream metadata icon to an HTTPS remote icon URL.

## [0.1.11] - 2026-12-30

### Fixed
- Added the `filez-manager` stock icon to the AppStream metadata.

## [0.1.10] - 2026-12-30

### Fixed
- Set the AppStream category to Utility and aligned the desktop entry categories.
- Completed the AppStream metadata with keywords, project links, input support, minimum display size, and release details from the template.

## [0.1.9] - 2026-12-29

### Added
- Drop action menu after dragging and dropping files, with Copy Here, Move Here, Link Here, and Cancel choices.
- Symbolic link creation from drops, with collision-safe naming and undo support.
- Context menu icons for background actions and file operations.

### Fixed
- Clippy float literal warnings in the new drop menu.

## [0.1.8] - 2026-12-29

### Added
- Default Apps settings for configuring desktop file associations, with AppImage and document type support.
- Open With chooser application icons and a shortcut to set the default application.
- Drag previews for file drags and folder drop targets in the sidebar.

### Fixed
- Default application saving and missing context-menu action icons.
- Overlapping application icons and labels in the Default Apps settings page.
- Clippy float literal warnings in the GUI.

## [0.1.7] - 2026-12-29

### Added
- AppStream metadata and matching desktop integration for Linux packages and the AppImage.

### Changed
- The Recent sidebar now lists folder names only.

## [0.1.6] - 2026-12-29

### Added
- GitHub Actions Linux AppImage release pipeline alongside GitLab CI.
- System desktop icon theme support for file and toolbar icons.
- Cross-folder display of tagged items and a README screenshots section.

### Fixed
- Color-tag handling and drag-and-drop behavior, with the dual-pane toolbar restored.
- List sorting and filtering of system volumes.

### Changed
- Refined toolbar and sidebar layout.
- Linux AppImage releases are built and published to both GitLab and GitHub.

## [0.1.5] - 2026-12-28

### Added
- Tabbed Settings dialog with dedicated sections.
- Drag-and-drop copy and move for files across tabs and both panes (copy by default; hold `Shift` to move).
- New PNG/ICO application artwork, a multi-size Linux hicolor icon set, and a centered icon in the README.

### Fixed
- Color-tag sidebar filters are now scoped per tab and clear when navigating, so files no longer disappear after switching folders.
- Dual-pane layout regression.
- Hardened file-operation and preference handling, including stricter workspace lints.

### Changed
- Minimum supported Rust version is now 1.91.
- Release packaging and documentation now target the Linux x86_64 AppImage only.

## [0.1.4] - 2026-12-27

### Added
- AppImage lasso selection and drag-and-drop mouse support.
- Dual-pane active panel highlighting.
- Settings About & Updates panel with GitLab link and AppImage update checking.

### Fixed
- Safe transfer replace behavior, including undo/data-loss protection and Keep Both defaults.
- Linux-only release builds now publish a stable direct-update filename: `filez.v<VERSION>-linux-x86_64.AppImage`.

## [0.1.3] - 2026-12-26

### Added
- Mounted Linux network-location discovery for SMB/CIFS, NFS/NFS4, SSHFS, and GVfs/FUSE shares.
- Dedicated Network sidebar section with mount status and source/filesystem details.
- rclone-backed cloud account foundation with optional remote detection.
- Settings and sidebar controls for cloud account connect, open, disconnect, and removal.
- Persistent custom Places folders and sidebar entries.
- Persistent macOS-style color tags with sidebar filtering and colored entry dots.
- Physical mouse Back/Forward navigation support.

### Fixed
- Linux Volumes filtering now excludes root, system, pseudo, loop, and optical mounts.
- Mouse selection in List and Icons views.
- Refresh toolbar icon geometry.
- Raster image preview thumbnail polling for PNG, JPEG, GIF, WebP, BMP, ICO, and TIFF files.
- Tagged Place and custom-place sidebar rendering.

### Security
- Cloud authentication secrets remain in rclone configuration rather than FileZ preferences.
- Network locations do not store passwords or remote credentials.

## [0.1.2] - 2026-12-26

### Added
- Persistent custom Places folders.
- Persistent color tags and tagged sidebar filtering.
- Physical mouse Back/Forward navigation support.

### Fixed
- Sidebar tag visibility and tagged-item indicators.

## [0.1.1] - 2026-12-26

### Added
- rclone cloud account foundation.
- Mounted network share support.

### Fixed
- Linux volume filtering.
- Mouse file selection.
- Refresh button icon rendering.
- PNG/JPG/JPEG and raster image previews.

## [0.1.0] - 2026-12-26

### Added
- Native Rust Linux file manager with file, folder, tab, dual-pane, search, preview, archive, and trash workflows.
- Windows and Linux release packaging.
- AppImage build and Windows portable zip.
