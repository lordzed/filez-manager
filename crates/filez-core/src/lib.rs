//! # filez-core
//!
//! Pure engine for **FileZ Manager** — a keyboard-first, native Linux file
//! manager. Nothing in this crate depends on a GUI toolkit, so every behavior
//! (sorting, search, transfers, trash, undo, themes, previews, git status) is
//! testable headlessly.
//!
//! | module | responsibility |
//! |---|---|
//! | [`util`] | formatting, natural sort, fuzzy matching, path validation |
//! | [`model`] | file kinds, directory listing, sorting |
//! | [`fs_ops`] | places, volumes, create/open/delete, terminal launch |
//! | [`trash`] | Freedesktop.org trash (`.trashinfo`, restore, purge) |
//! | [`sizes`] | cancellable recursive folder sizing |
//! | [`treemap`] | disk-usage scan and squarified treemap layout |
//! | [`frecency`] | frequency + recency ranking for the command palette |
//! | [`prefs`] | persisted preferences, per-folder views, workspaces |
//! | [`theme`] | bundled theme JSON loader and surface/selection derivation |
//! | [`history`] | operation log with two-phase safe undo |
//! | [`ops`] | background copy/move queue with pause, cancel, conflicts, verify |
//! | [`batch_rename`] | batch rename plans (case, numbering, regex-like tokens) |
//! | [`search`] | plain-English + field query language and background file index |
//! | [`archive`] | ZIP / tar / tar.gz listing, creation and safe extraction |
//! | [`preview`] | text/binary detection, syntax highlighting, CSV, metadata |
//! | [`git`] | read-only repository status |

pub mod archive;
pub mod appimage;
pub mod desktop_apps;
pub mod default_apps;
pub mod batch_rename;
pub mod cloud;
pub mod frecency;
pub mod fs_ops;
pub mod git;
pub mod history;
pub mod model;
pub mod ops;
pub mod prefs;
pub mod preview;
pub mod search;
pub mod sizes;
pub mod theme;
pub mod trash;
pub mod treemap;
pub mod util;
pub mod updater;

/// Version reported by the CLI and the About pane.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
