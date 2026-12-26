//! Archive browsing and extraction for ZIP and tar / tar.gz files, plus ZIP
//! creation. Extraction sanitizes every entry path and never creates symlinks,
//! so hostile archives cannot write outside the destination folder.

use crate::util::split_ext;
use flate2::read::GzDecoder;
use std::fs::{self, File};
use std::io::{self, BufReader, BufWriter, Read, Write};
use std::path::{Component, Path, PathBuf};
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipArchive, ZipWriter};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ArchiveFormat {
    Zip,
    Tar,
    TarGz,
}

impl ArchiveFormat {
    pub fn label(self) -> &'static str {
        match self {
            ArchiveFormat::Zip => "ZIP archive",
            ArchiveFormat::Tar => "Tar archive",
            ArchiveFormat::TarGz => "Compressed tar archive",
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum ArchiveError {
    #[error("File operation failed: {0}")]
    Io(#[from] io::Error),
    #[error("Unsupported archive: {0}")]
    Unsupported(String),
    #[error("Invalid archive: {0}")]
    Invalid(String),
    #[error("Archive error: {0}")]
    Zip(#[from] zip::result::ZipError),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ArchiveEntry {
    pub name: String,
    pub size: u64,
    pub compressed_size: Option<u64>,
    pub is_dir: bool,
    pub modified: Option<u64>,
}

/// Recognise archive formats we can list and extract.
pub fn detect_format(path: &Path) -> Option<ArchiveFormat> {
    let name = path.file_name()?.to_string_lossy().to_ascii_lowercase();
    if name.ends_with(".tar.gz") || name.ends_with(".tgz") || name.ends_with(".tar.z") {
        return Some(ArchiveFormat::TarGz);
    }
    if name.ends_with(".tar") {
        return Some(ArchiveFormat::Tar);
    }
    let (_, ext) = split_ext(&name);
    let ext = ext.trim_start_matches('.');
    match ext {
        "zip" | "jar" | "war" | "whl" | "epub" | "cbz" | "docx" | "xlsx" | "pptx" | "odt"
        | "ods" | "odp" | "apk" | "ipa" | "xpi" | "vsix" | "aab" => Some(ArchiveFormat::Zip),
        _ => None,
    }
}

/// A default archive filename for the "Compress" action.
pub fn archive_default_name(sources: &[PathBuf], format: ArchiveFormat) -> String {
    let ext = match format {
        ArchiveFormat::Zip => ".zip",
        ArchiveFormat::Tar => ".tar",
        ArchiveFormat::TarGz => ".tar.gz",
    };
    let stem = if sources.len() == 1 {
        sources[0]
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .map(|n| {
                if sources[0].is_dir() {
                    n
                } else {
                    split_ext(&n).0.to_string()
                }
            })
            .filter(|n| !n.is_empty() && n != "." && n != "..")
            .unwrap_or_else(|| "Archive".into())
    } else {
        "Archive".into()
    };
    format!("{stem}{ext}")
}

/// Clean an archive member path. Returns `None` for anything that could escape
/// the extraction root (absolute paths, drive prefixes, `..` components, NUL).
pub fn sanitize_entry_path(name: &str) -> Option<PathBuf> {
    if name.contains('\0') {
        return None;
    }
    let normalized = name.replace('\\', "/");
    let trimmed = normalized.trim_start_matches("./");
    // Reject absolute paths and Windows drive/UNC prefixes outright.
    if normalized.starts_with('/') || normalized.starts_with("//") {
        return None;
    }
    let bytes = normalized.as_bytes();
    if bytes.len() >= 2 && bytes[1] == b':' && bytes[0].is_ascii_alphabetic() {
        return None;
    }
    let _ = trimmed;
    let mut out = PathBuf::new();
    for part in normalized.split('/') {
        match part {
            "" | "." => continue,
            ".." => return None,
            other => {
                // Reject components that are themselves drive-like or all dots.
                if other.chars().all(|c| c == '.') {
                    return None;
                }
                out.push(other);
            }
        }
    }
    if out.as_os_str().is_empty() {
        None
    } else {
        Some(out)
    }
}

fn open_zip(path: &Path) -> Result<ZipArchive<BufReader<File>>, ArchiveError> {
    let file = File::open(path)?;
    Ok(ZipArchive::new(BufReader::new(file))?)
}

fn with_tar<T>(
    path: &Path,
    format: ArchiveFormat,
    f: impl FnOnce(&mut tar::Archive<Box<dyn Read>>) -> Result<T, ArchiveError>,
) -> Result<T, ArchiveError> {
    let file = File::open(path)?;
    let reader: Box<dyn Read> = match format {
        ArchiveFormat::Tar => Box::new(BufReader::new(file)),
        ArchiveFormat::TarGz => Box::new(BufReader::new(GzDecoder::new(BufReader::new(file)))),
        ArchiveFormat::Zip => return Err(ArchiveError::Unsupported("not a tar archive".into())),
    };
    let mut archive = tar::Archive::new(reader);
    f(&mut archive)
}

fn format_of(path: &Path) -> Result<ArchiveFormat, ArchiveError> {
    detect_format(path).ok_or_else(|| {
        ArchiveError::Unsupported(format!("“{}” is not a ZIP or tar archive", path.display()))
    })
}

/// List archive members without extracting anything.
pub fn list_entries(path: &Path) -> Result<Vec<ArchiveEntry>, ArchiveError> {
    match format_of(path)? {
        ArchiveFormat::Zip => {
            let mut archive = open_zip(path)?;
            let mut out = Vec::with_capacity(archive.len());
            for i in 0..archive.len() {
                let entry = archive.by_index(i)?;
                let name = entry.name().replace('\\', "/");
                let is_dir = entry.is_dir() || name.ends_with('/');
                out.push(ArchiveEntry {
                    name,
                    size: entry.size(),
                    compressed_size: Some(entry.compressed_size()),
                    is_dir,
                    modified: entry.last_modified().and_then(zip_datetime_to_unix),
                });
            }
            Ok(out)
        }
        format @ (ArchiveFormat::Tar | ArchiveFormat::TarGz) => with_tar(path, format, |archive| {
            let mut out = Vec::new();
            for entry in archive.entries()? {
                let entry = entry?;
                let entry_type = entry.header().entry_type();
                let name = entry.path()?.to_string_lossy().replace('\\', "/");
                let is_dir = entry_type.is_dir() || name.ends_with('/');
                let size = entry.header().size().unwrap_or(0);
                let modified = entry.header().mtime().ok();
                out.push(ArchiveEntry { name, size, compressed_size: None, is_dir, modified });
            }
            Ok(out)
        }),
    }
}

fn zip_datetime_to_unix(dt: zip::DateTime) -> Option<u64> {
    use chrono::{Local, TimeZone};
    let date = chrono::NaiveDate::from_ymd_opt(dt.year() as i32, dt.month() as u32, dt.day() as u32)?;
    let naive = date.and_hms_opt(dt.hour() as u32, dt.minute() as u32, dt.second() as u32)?;
    let local = Local.from_local_datetime(&naive).earliest()?;
    Some(local.timestamp().max(0) as u64)
}

/// Read one member, returning at most `max_bytes` bytes.
pub fn read_entry(path: &Path, entry_name: &str, max_bytes: usize) -> Result<Vec<u8>, ArchiveError> {
    let wanted = entry_name.replace('\\', "/");
    match format_of(path)? {
        ArchiveFormat::Zip => {
            let mut archive = open_zip(path)?;
            for i in 0..archive.len() {
                let entry = archive.by_index(i)?;
                if entry.name().replace('\\', "/") == wanted {
                    let mut out = Vec::new();
                    entry.take(max_bytes as u64).read_to_end(&mut out)?;
                    return Ok(out);
                }
            }
            Err(ArchiveError::Invalid(format!("“{entry_name}” is not in the archive")))
        }
        format @ (ArchiveFormat::Tar | ArchiveFormat::TarGz) => with_tar(path, format, |archive| {
            for entry in archive.entries()? {
                let entry = entry?;
                let name = entry.path()?.to_string_lossy().replace('\\', "/");
                if name == wanted {
                    let mut out = Vec::new();
                    entry.take(max_bytes as u64).read_to_end(&mut out)?;
                    return Ok(out);
                }
            }
            Err(ArchiveError::Invalid(format!("“{entry_name}” is not in the archive")))
        }),
    }
}

fn parent_chain_safe(root: &Path, rel: &Path) -> bool {
    let comps: Vec<Component<'_>> = rel.components().collect();
    let mut current = root.to_path_buf();
    for comp in comps.iter().take(comps.len().saturating_sub(1)) {
        current.push(comp.as_os_str());
        if let Ok(meta) = fs::symlink_metadata(&current) {
            if meta.file_type().is_symlink() {
                return false;
            }
        }
    }
    true
}

fn record_top(created: &mut Vec<PathBuf>, dest: &Path, rel: &Path) {
    if let Some(first) = rel.components().next() {
        let top = dest.join(first.as_os_str());
        if !created.contains(&top) {
            created.push(top);
        }
    }
}

/// Extract every safe member under `dest_dir`. Members with absolute paths,
/// `..` components or symlink types are skipped. Returns the top-level paths
/// created in `dest_dir` (for undo and selection).
pub fn extract_all(path: &Path, dest_dir: &Path) -> Result<Vec<PathBuf>, ArchiveError> {
    fs::create_dir_all(dest_dir)?;
    let mut created: Vec<PathBuf> = Vec::new();
    match format_of(path)? {
        ArchiveFormat::Zip => {
            let mut archive = open_zip(path)?;
            for i in 0..archive.len() {
                let mut entry = archive.by_index(i)?;
                // Refuse symlinks encoded in the ZIP metadata.
                if let Some(mode) = entry.unix_mode() {
                    if mode & 0o170000 == 0o120000 {
                        continue;
                    }
                }
                let name = entry.name().replace('\\', "/");
                let Some(rel) = sanitize_entry_path(&name) else { continue };
                let target = dest_dir.join(&rel);
                if !parent_chain_safe(dest_dir, &rel) {
                    continue;
                }
                if entry.is_dir() || name.ends_with('/') {
                    fs::create_dir_all(&target)?;
                    record_top(&mut created, dest_dir, &rel);
                    continue;
                }
                if let Some(parent) = target.parent() {
                    fs::create_dir_all(parent)?;
                }
                let mut out = File::create(&target)?;
                io::copy(&mut entry, &mut out)?;
                out.flush()?;
                record_top(&mut created, dest_dir, &rel);
            }
        }
        format @ (ArchiveFormat::Tar | ArchiveFormat::TarGz) => with_tar(path, format, |archive| {
            for entry in archive.entries()? {
                let mut entry = entry?;
                let entry_type = entry.header().entry_type();
                // Only regular files and directories; links and devices are skipped.
                if entry_type.is_symlink() || entry_type.is_hard_link() || !(entry_type.is_file() || entry_type.is_dir()) {
                    continue;
                }
                let name = entry.path()?.to_string_lossy().replace('\\', "/");
                let Some(rel) = sanitize_entry_path(&name) else { continue };
                if !parent_chain_safe(dest_dir, &rel) {
                    continue;
                }
                let target = dest_dir.join(&rel);
                if entry_type.is_dir() {
                    fs::create_dir_all(&target)?;
                    record_top(&mut created, dest_dir, &rel);
                    continue;
                }
                if let Some(parent) = target.parent() {
                    fs::create_dir_all(parent)?;
                }
                let mut out = File::create(&target)?;
                io::copy(&mut entry, &mut out)?;
                out.flush()?;
                if let Ok(mtime) = entry.header().mtime() {
                    let _ = out.set_modified(crate::util::from_unix_secs(mtime));
                }
                record_top(&mut created, dest_dir, &rel);
            }
            Ok(())
        })?,
    }
    Ok(created)
}

fn file_options(executable: bool) -> SimpleFileOptions {
    let mode = if executable { 0o755 } else { 0o644 };
    SimpleFileOptions::default()
        .compression_method(CompressionMethod::Deflated)
        .unix_permissions(mode)
}

fn dir_options() -> SimpleFileOptions {
    SimpleFileOptions::default().unix_permissions(0o755)
}

/// Create a ZIP archive containing `sources` (files or folders, recursively)
/// under their own names. Returns the archive path.
pub fn create_zip(sources: &[PathBuf], dest_zip: &Path) -> Result<PathBuf, ArchiveError> {
    if sources.is_empty() {
        return Err(ArchiveError::Invalid("Nothing selected to compress".into()));
    }
    if let Some(parent) = dest_zip.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)?;
        }
    }
    let file = File::create(dest_zip)?;
    let dest_canon = fs::canonicalize(dest_zip).ok();
    let mut writer = ZipWriter::new(BufWriter::new(file));
    let result = (|| -> Result<(), ArchiveError> {
        for src in sources {
            let Some(base) = src.file_name() else {
                return Err(ArchiveError::Invalid(format!("Cannot compress “{}”", src.display())));
            };
            let base_name = base.to_string_lossy().replace('\\', "/");
            let meta = fs::symlink_metadata(src)?;
            if meta.file_type().is_symlink() {
                continue;
            }
            if meta.is_dir() {
                writer.add_directory(format!("{base_name}/"), dir_options())?;
                let mut children: Vec<_> = walkdir::WalkDir::new(src)
                    .follow_links(false)
                    .min_depth(1)
                    .into_iter()
                    .filter_map(|e| e.ok())
                    .collect();
                children.sort_by(|a, b| {
                    let ap = a.path().strip_prefix(src).unwrap_or(a.path());
                    let bp = b.path().strip_prefix(src).unwrap_or(b.path());
                    ap.cmp(bp)
                });
                for child in children {
                    let ft = child.file_type();
                    if !(ft.is_file() || ft.is_dir()) {
                        continue;
                    }
                    let rel = child.path().strip_prefix(src).unwrap_or(child.path());
                    let mut name = format!("{base_name}/{}", rel.to_string_lossy().replace('\\', "/"));
                    if ft.is_dir() {
                        name.push('/');
                        writer.add_directory(&name, dir_options())?;
                        continue;
                    }
                    if let Some(dc) = &dest_canon {
                        if fs::canonicalize(child.path()).ok().as_ref() == Some(dc) {
                            continue; // never archive the archive being written
                        }
                    }
                    let exec = is_executable(child.path());
                    writer.start_file(&name, file_options(exec))?;
                    let mut f = File::open(child.path())?;
                    io::copy(&mut f, &mut writer)?;
                }
            } else if meta.is_file() {
                let exec = is_executable(src);
                writer.start_file(&base_name, file_options(exec))?;
                let mut f = File::open(src)?;
                io::copy(&mut f, &mut writer)?;
            }
        }
        Ok(())
    })();
    let finish = writer.finish();
    match (result, finish) {
        (Err(err), _) => Err(err),
        (Ok(()), Err(err)) => Err(err.into()),
        (Ok(()), Ok(mut inner)) => {
            inner.flush()?;
            Ok(dest_zip.to_path_buf())
        }
    }
}

#[cfg(unix)]
fn is_executable(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    fs::metadata(path).map(|m| m.is_file() && (m.permissions().mode() & 0o111) != 0).unwrap_or(false)
}

#[cfg(not(unix))]
fn is_executable(_path: &Path) -> bool {
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::write::GzEncoder;
    use flate2::Compression;

    fn entry_names(entries: &[ArchiveEntry]) -> Vec<&str> {
        entries.iter().map(|e| e.name.as_str()).collect()
    }

    #[test]
    fn detects_supported_formats() {
        assert_eq!(detect_format(Path::new("/a/b/photos.zip")), Some(ArchiveFormat::Zip));
        assert_eq!(detect_format(Path::new("/a/b/BOOK.EPUB")), Some(ArchiveFormat::Zip));
        assert_eq!(detect_format(Path::new("/a/b/backup.TAR")), Some(ArchiveFormat::Tar));
        assert_eq!(detect_format(Path::new("/a/b/src.tar.gz")), Some(ArchiveFormat::TarGz));
        assert_eq!(detect_format(Path::new("/a/b/src.TGZ")), Some(ArchiveFormat::TarGz));
        assert_eq!(detect_format(Path::new("/a/b/notes.txt")), None);
        assert_eq!(detect_format(Path::new("/a/b/archive.rar")), None);
    }

    #[test]
    fn sanitizes_unsafe_member_paths() {
        assert_eq!(sanitize_entry_path("folder/file.txt"), Some(PathBuf::from("folder").join("file.txt")));
        assert_eq!(sanitize_entry_path("./a/./b.txt"), Some(PathBuf::from("a").join("b.txt")));
        assert_eq!(sanitize_entry_path("a\\b\\c.txt"), Some(PathBuf::from("a").join("b").join("c.txt")));
        assert_eq!(sanitize_entry_path("../evil.txt"), None);
        assert_eq!(sanitize_entry_path("a/../../evil.txt"), None);
        assert_eq!(sanitize_entry_path("/etc/passwd"), None);
        assert_eq!(sanitize_entry_path("\\\\server\\share\\x"), None);
        assert_eq!(sanitize_entry_path("C:\\Windows\\x"), None);
        assert_eq!(sanitize_entry_path("a/\0b"), None);
        assert_eq!(sanitize_entry_path(""), None);
        assert_eq!(sanitize_entry_path("./"), None);
    }

    #[test]
    fn zip_create_list_read_extract_roundtrip() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("bundle");
        fs::create_dir_all(src.join("nested/deep")).unwrap();
        fs::write(src.join("readme.txt"), "hello archive").unwrap();
        fs::write(src.join("nested/deep/data.bin"), vec![9u8; 5000]).unwrap();
        let loose = dir.path().join("loose.md");
        fs::write(&loose, "# Title").unwrap();

        let zip_path = dir.path().join("out/pack.zip");
        let made = create_zip(&[src, loose.clone()], &zip_path).unwrap();
        assert_eq!(made, zip_path);

        let entries = list_entries(&zip_path).unwrap();
        let names = entry_names(&entries);
        assert!(names.contains(&"bundle/"), "{names:?}");
        assert!(names.contains(&"bundle/readme.txt"), "{names:?}");
        assert!(names.contains(&"bundle/nested/deep/data.bin"), "{names:?}");
        assert!(names.contains(&"loose.md"), "{names:?}");
        let data = entries.iter().find(|e| e.name.ends_with("data.bin")).unwrap();
        assert_eq!(data.size, 5000);
        assert!(!data.is_dir);
        assert!(data.compressed_size.is_some());

        let bytes = read_entry(&zip_path, "bundle/readme.txt", 1024).unwrap();
        assert_eq!(bytes, b"hello archive");
        let limited = read_entry(&zip_path, "bundle/nested/deep/data.bin", 100).unwrap();
        assert_eq!(limited.len(), 100);
        assert!(read_entry(&zip_path, "missing.txt", 100).is_err());

        let dest = dir.path().join("extracted");
        let created = extract_all(&zip_path, &dest).unwrap();
        assert_eq!(created.len(), 2, "{created:?}");
        assert!(created.contains(&dest.join("bundle")));
        assert!(created.contains(&dest.join("loose.md")));
        assert_eq!(fs::read_to_string(dest.join("bundle/readme.txt")).unwrap(), "hello archive");
        assert_eq!(fs::metadata(dest.join("bundle/nested/deep/data.bin")).unwrap().len(), 5000);
        assert_eq!(fs::read_to_string(dest.join("loose.md")).unwrap(), "# Title");

        assert!(create_zip(&[], &dir.path().join("empty.zip")).is_err());
    }

    #[test]
    fn tar_gz_roundtrip_and_extract() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("tree");
        fs::create_dir_all(src.join("sub")).unwrap();
        fs::write(src.join("one.txt"), "first").unwrap();
        fs::write(src.join("sub/two.txt"), "second").unwrap();

        let tgz = dir.path().join("tree.tar.gz");
        {
            let file = File::create(&tgz).unwrap();
            let enc = GzEncoder::new(BufWriter::new(file), Compression::default());
            let mut builder = tar::Builder::new(enc);
            builder.append_dir_all("bundle", &src).unwrap();
            builder.into_inner().unwrap().finish().unwrap();
        }
        let entries = list_entries(&tgz).unwrap();
        let names = entry_names(&entries);
        assert!(names.iter().any(|n| n.ends_with("one.txt")), "{names:?}");
        assert!(names.iter().any(|n| n.ends_with("sub/two.txt")), "{names:?}");
        assert!(entries.iter().any(|e| e.is_dir));

        let read = read_entry(&tgz, "bundle/sub/two.txt", 100).unwrap();
        assert_eq!(read, b"second");

        let dest = dir.path().join("out");
        let created = extract_all(&tgz, &dest).unwrap();
        assert_eq!(created, vec![dest.join("bundle")]);
        assert_eq!(fs::read_to_string(dest.join("bundle/sub/two.txt")).unwrap(), "second");
        assert_eq!(fs::read_to_string(dest.join("bundle/one.txt")).unwrap(), "first");
    }

    #[test]
    fn hostile_zip_members_are_skipped() {
        let dir = tempfile::tempdir().unwrap();
        let zip_path = dir.path().join("hostile.zip");
        {
            let file = File::create(&zip_path).unwrap();
            let mut writer = ZipWriter::new(file);
            let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
            writer.start_file("../escape.txt", opts).unwrap();
            writer.write_all(b"bad").unwrap();
            writer.start_file("/absolute.txt", opts).unwrap();
            writer.write_all(b"bad").unwrap();
            writer.start_file("safe/ok.txt", opts).unwrap();
            writer.write_all(b"good").unwrap();
            writer.start_file("safe/../../escape2.txt", opts).unwrap();
            writer.write_all(b"bad").unwrap();
            writer.finish().unwrap();
        }
        let entries = list_entries(&zip_path).unwrap();
        assert_eq!(entries.len(), 4, "listing still shows raw names");

        let container = dir.path().join("container");
        let dest = container.join("inner/dest");
        let created = extract_all(&zip_path, &dest).unwrap();
        assert_eq!(created, vec![dest.join("safe")]);
        assert_eq!(fs::read_to_string(dest.join("safe/ok.txt")).unwrap(), "good");
        assert!(!dir.path().join("escape.txt").exists());
        assert!(!container.join("inner/escape2.txt").exists());
        assert!(!container.join("inner/dest/absolute.txt").exists());
        assert!(!dest.join("../escape.txt").exists());
    }

    #[test]
    fn tar_symlinks_are_not_created() {
        use std::io::Cursor;
        let dir = tempfile::tempdir().unwrap();
        let tar_path = dir.path().join("links.tar");
        {
            let file = File::create(&tar_path).unwrap();
            let mut builder = tar::Builder::new(file);
            let data = b"payload";
            let mut header = tar::Header::new_gnu();
            header.set_size(data.len() as u64);
            header.set_mode(0o644);
            header.set_cksum();
            builder.append_data(&mut header, "dir/file.txt", &data[..]).unwrap();
            let mut link = tar::Header::new_gnu();
            link.set_entry_type(tar::EntryType::Symlink);
            link.set_size(0);
            link.set_mode(0o777);
            builder.append_link(&mut link, "dir/link", "/etc/passwd").unwrap();
            builder.finish().unwrap();
        }
        let dest = dir.path().join("out");
        let created = extract_all(&tar_path, &dest).unwrap();
        assert_eq!(created, vec![dest.join("dir")]);
        assert!(dest.join("dir/file.txt").exists());
        assert!(fs::symlink_metadata(dest.join("dir/link")).is_err());
        let _ = Cursor::new(Vec::<u8>::new());
    }

    #[test]
    fn default_archive_names() {
        let files = vec![PathBuf::from("/tmp/report.final.pdf")];
        assert_eq!(archive_default_name(&files, ArchiveFormat::Zip), "report.final.zip");
        let folders = vec![PathBuf::from("/tmp/Photos")];
        assert_eq!(archive_default_name(&folders, ArchiveFormat::TarGz), "Photos.tar.gz");
        let two = vec![PathBuf::from("/tmp/a.txt"), PathBuf::from("/tmp/b.txt")];
        assert_eq!(archive_default_name(&two, ArchiveFormat::Zip), "Archive.zip");
    }
}
