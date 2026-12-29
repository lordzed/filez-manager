//! Common file formats and Linux desktop default applications.

use crate::desktop_apps::{self, DesktopApp};

/// A file format offered in Settings.
#[derive(Clone, Copy, Debug)]
pub struct Format {
    /// Human-readable format name.
    pub name: &'static str,
    /// File extension without a leading dot.
    pub extension: &'static str,
    /// Settings group.
    pub category: &'static str,
    /// Desktop MIME type.
    pub mime: &'static str,
    /// Alternate MIME types used by some installations.
    pub aliases: &'static [&'static str],
}

/// Formats shown in the Default Apps settings.
pub const FORMATS: &[Format] = &[
    Format { name: "PDF", extension: "pdf", category: "Documents", mime: "application/pdf", aliases: &[] },
    Format { name: "Word document", extension: "docx", category: "Documents", mime: "application/vnd.openxmlformats-officedocument.wordprocessingml.document", aliases: &[] },
    Format { name: "Text file", extension: "txt", category: "Documents", mime: "text/plain", aliases: &[] },
    Format { name: "JPEG image", extension: "jpg", category: "Images", mime: "image/jpeg", aliases: &[] },
    Format { name: "PNG image", extension: "png", category: "Images", mime: "image/png", aliases: &[] },
    Format { name: "SVG image", extension: "svg", category: "Images", mime: "image/svg+xml", aliases: &[] },
    Format { name: "MP4 video", extension: "mp4", category: "Media", mime: "video/mp4", aliases: &[] },
    Format { name: "MP3 audio", extension: "mp3", category: "Media", mime: "audio/mpeg", aliases: &[] },
    Format { name: "ZIP archive", extension: "zip", category: "Archives", mime: "application/zip", aliases: &[] },
    Format { name: "AppImage", extension: "appimage", category: "Applications", mime: "application/vnd.appimage", aliases: &["application/x-iso9660-appimage"] },
];

/// The current default and compatible applications for a format.
#[derive(Clone, Debug)]
pub struct FormatApps {
    /// Format metadata.
    pub format: Format,
    /// MIME type currently used by the desktop.
    pub mime: String,
    /// Current default, if registered.
    pub current: Option<DesktopApp>,
    /// Compatible applications.
    pub apps: Vec<DesktopApp>,
}

/// Read desktop associations for the settings page.
pub fn load() -> Vec<FormatApps> {
    let installed = desktop_apps::installed();
    FORMATS.iter().map(|&format| {
        let mut mime = format.mime.to_owned();
        let mut current = desktop_apps::default_for_mime(&mime);
        if current.is_none() {
            for alias in format.aliases {
                if let Some(app) = desktop_apps::default_for_mime(alias) {
                    mime = (*alias).to_owned();
                    current = Some(app);
                    break;
                }
            }
        }
        let apps = installed.iter().filter(|app| {
            app.mime_types.iter().any(|m| m == format.mime || format.aliases.contains(&m.as_str()))
        }).cloned().collect();
        FormatApps { format, mime, current, apps }
    }).collect()
}

/// Set a format's default across its known MIME aliases.
pub fn set_format_default(mime: &str, app: &DesktopApp) -> std::io::Result<()> {
    let format = FORMATS.iter().find(|f| f.mime == mime || f.aliases.contains(&mime))
        .ok_or_else(|| std::io::Error::other("Unknown file format"))?;
    desktop_apps::set_default(format.mime, app)?;
    for alias in format.aliases {
        desktop_apps::set_default(alias, app)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_include_appimage_and_pdf() {
        assert!(FORMATS.iter().any(|f| f.extension == "pdf" && f.mime == "application/pdf"));
        assert!(FORMATS.iter().any(|f| f.extension == "appimage" && f.aliases.contains(&"application/x-iso9660-appimage")));
    }
}
