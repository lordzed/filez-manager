//! FileZ Manager for Linux - native egui/eframe desktop UI.

pub mod app;
mod default_apps;
pub mod icons;
pub mod overlays;
pub mod panels;
pub mod preview_ui;
pub mod state;
pub mod system_icons;
pub mod theme_map;
pub mod thumbs;
pub mod util;
pub mod views;

pub use app::{LaunchOptions, FilezApp};

/// Launch the native FileZ Manager window. Blocks until the window is closed.
pub fn run(options: LaunchOptions) -> Result<(), String> {
    let viewport = eframe::egui::ViewportBuilder::default()
        .with_title("FileZ Manager")
        .with_app_id("com.gitlab.lzzed07.FileZManager")
        .with_inner_size([1280.0, 820.0])
        .with_min_inner_size([760.0, 480.0])
        .with_drag_and_drop(true);
    let native = eframe::NativeOptions {
        viewport,
        ..Default::default()
    };
    eframe::run_native(
        "FileZ Manager",
        native,
        Box::new(move |cc| Ok(Box::new(FilezApp::new(cc, options)))),
    )
    .map_err(|err| format!("Could not start the FileZ Manager window: {err}"))
}
