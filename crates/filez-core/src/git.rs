//! Read-only git awareness for folder listings and the inspector.
//!
//! Every git invocation disables optional locks and hooks so a file manager
//! can never disturb the repository it is merely displaying:
//! `git --no-optional-locks -c core.fsmonitor=false -c core.hooksPath=/dev/null`.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GitInfo {
    pub root: PathBuf,
    pub is_repo: bool,
    pub branch: Option<String>,
    pub upstream: Option<String>,
    pub ahead: u32,
    pub behind: u32,
    /// Absolute path -> single status letter (see [`status_label`]).
    pub statuses: HashMap<PathBuf, char>,
}

impl GitInfo {
    pub fn none(root: &Path) -> Self {
        Self { root: root.to_path_buf(), ..Default::default() }
    }

    /// Number of changed entries below `dir` (including tracked-but-deleted
    /// files that no longer exist). For non-repo info this is 0.
    pub fn changed_count(&self) -> usize {
        self.statuses.len()
    }

    pub fn has_changes(&self) -> bool {
        !self.statuses.is_empty()
    }

    /// Status letter for `path` itself.
    pub fn status_of(&self, path: &Path) -> Option<char> {
        self.statuses.get(path).copied()
    }

    /// Compact text for the inspector, e.g. `main · 2 changes`, `main ↑2 ↓1`.
    pub fn summary(&self) -> String {
        if !self.is_repo {
            return "Not a repository".into();
        }
        let mut parts = Vec::new();
        parts.push(self.branch.clone().unwrap_or_else(|| "HEAD (detached)".into()));
        if self.ahead > 0 {
            parts.push(format!("↑{}", self.ahead));
        }
        if self.behind > 0 {
            parts.push(format!("↓{}", self.behind));
        }
        let changes = self.changed_count();
        parts.push(match changes {
            0 => "clean".into(),
            1 => "1 change".into(),
            n => format!("{n} changes"),
        });
        parts.join(" · ")
    }
}

/// Run a git subcommand with the safe flags. Returns `None` when git is not
/// installed or exits unsuccessfully.
fn git_output(root: &Path, args: &[&str]) -> Option<Vec<u8>> {
    let output = Command::new("git")
        .arg("-C")
        .arg(root)
        .args(["--no-optional-locks", "-c", "core.fsmonitor=false", "-c", "core.hooksPath=/dev/null"])
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    if output.status.success() {
        Some(output.stdout)
    } else {
        None
    }
}

/// Locate the repository containing `path` (works for a file or a folder).
pub fn repo_root(path: &Path) -> Option<PathBuf> {
    let dir = if path.is_dir() { path } else { path.parent()? };
    let out = git_output(dir, &["rev-parse", "--show-toplevel"])?;
    let text = String::from_utf8_lossy(&out);
    let line = text.lines().next()?.trim();
    if line.is_empty() {
        None
    } else {
        Some(PathBuf::from(line))
    }
}

fn repo_root_fast(path: &Path) -> Option<PathBuf> {
    // Walk upward looking for `.git` first; only ask git when it exists.
    let mut cur = if path.is_dir() { path.to_path_buf() } else { path.parent()?.to_path_buf() };
    loop {
        if cur.join(".git").exists() {
            return repo_root(&cur);
        }
        if !cur.pop() {
            return None;
        }
    }
}

fn parse_branch(line: &str, info: &mut GitInfo) {
    // `## main...origin/main [ahead 1, behind 2]`, `## HEAD (no branch)`, `## No commits yet on main`
    let rest = line.trim_start_matches('#').trim();
    if let Some(rest) = rest.strip_prefix("Initial commit on ") {
        info.branch = Some(rest.trim().to_string());
        return;
    }
    if let Some(rest) = rest.strip_prefix("No commits yet on ") {
        info.branch = Some(rest.trim().to_string());
        return;
    }
    let (head, tracking) = match rest.split_once(" [") {
        Some((h, t)) => (h.trim(), Some(t.trim_end_matches(']'))),
        None => (rest.trim(), None),
    };
    if head.starts_with("HEAD (no branch)") || head.is_empty() {
        info.branch = None;
    } else if let Some((local, upstream)) = head.split_once("...") {
        info.branch = Some(local.to_string());
        if !upstream.is_empty() {
            info.upstream = Some(upstream.to_string());
        }
    } else {
        info.branch = Some(head.to_string());
    }
    if let Some(t) = tracking {
        for part in t.split(',') {
            let part = part.trim();
            if let Some(n) = part.strip_prefix("ahead ").and_then(|n| n.trim().parse::<u32>().ok()) {
                info.ahead = n;
            } else if let Some(n) = part.strip_prefix("behind ").and_then(|n| n.trim().parse::<u32>().ok()) {
                info.behind = n;
            } else if part == "gone" {
                info.upstream = None;
            }
        }
    }
}

fn status_letter(xy: &[u8]) -> Option<char> {
    if xy.len() < 2 {
        return None;
    }
    let (x, y) = (xy[0] as char, xy[1] as char);
    if x == '?' && y == '?' {
        return Some('?');
    }
    if x == '!' && y == '!' {
        return None; // ignored
    }
    if x == 'U' || y == 'U' || (x == 'A' && y == 'A') || (x == 'D' && y == 'D') {
        return Some('U');
    }
    let pick = if x != ' ' && x != '?' { x } else { y };
    Some(match pick {
        'M' | 'T' => 'M',
        'A' => 'A',
        'D' => 'D',
        'R' => 'R',
        'C' => 'C',
        '?' => '?',
        other => other,
    })
}

fn parse_status(root: &Path, data: &[u8]) -> GitInfo {
    let mut info = GitInfo { root: root.to_path_buf(), is_repo: true, ..Default::default() };
    let records: Vec<&[u8]> = data.split(|b| *b == 0).collect();
    let mut i = 0usize;
    while i < records.len() {
        let rec = records[i];
        i += 1;
        if rec.is_empty() {
            continue;
        }
        if rec.starts_with(b"## ") {
            let line = String::from_utf8_lossy(rec);
            parse_branch(&line, &mut info);
            continue;
        }
        if rec.len() < 4 {
            continue;
        }
        let xy = &rec[..2];
        let path_bytes = &rec[3..];
        let path_text = String::from_utf8_lossy(path_bytes);
        let letter = status_letter(xy);
        let Some(letter) = letter else {
            // Rename source still needs its second record skipped.
            if xy[0] == b'R' || xy[0] == b'C' || xy[1] == b'R' || xy[1] == b'C' {
                i += 1;
            }
            continue;
        };
        info.statuses.insert(root.join(Path::new(path_text.as_ref())), letter);
        // Rename/copy entries are followed by the original path; skip it.
        if xy[0] == b'R' || xy[0] == b'C' || xy[1] == b'R' || xy[1] == b'C' {
            i += 1;
        }
    }
    info
}

/// Inspect the repository at (or above) `root`. Never fails: non-repositories
/// and missing git return `GitInfo { is_repo: false, .. }`.
pub fn status(root: &Path) -> GitInfo {
    let Some(top) = repo_root_fast(root) else {
        return GitInfo::none(root);
    };
    let Some(out) = git_output(
        &top,
        &["status", "--porcelain=v1", "-z", "--branch", "--untracked-files=all"],
    ) else {
        return GitInfo::none(root);
    };
    parse_status(&top, &out)
}

/// Status for the repository containing a specific file, if it is tracked or
/// untracked inside a repo (used by the inspector on a single selection).
pub fn status_for(path: &Path) -> Option<(GitInfo, char)> {
    let info = status(path);
    if !info.is_repo {
        return None;
    }
    let letter = info.status_of(path)?;
    Some((info, letter))
}

/// Human description for a status letter.
pub fn status_label(letter: char) -> &'static str {
    match letter {
        'M' => "Modified",
        'A' => "Added",
        'D' => "Deleted",
        'R' => "Renamed",
        'C' => "Copied",
        '?' => "Untracked",
        'U' => "Conflicted",
        'T' => "Type changed",
        _ => "Changed",
    }
}

/// Very short badge text for a row. `None` for clean files.
pub fn badge_for(letter: char) -> Option<&'static str> {
    Some(match letter {
        'M' => "M",
        'A' => "A",
        'D' => "D",
        'R' => "R",
        'C' => "C",
        '?' => "U",
        'U' => "!",
        'T' => "T",
        _ => return None,
    })
}

/// Tooltip for a status letter.
pub fn tooltip_for(letter: char) -> &'static str {
    match letter {
        '?' => "Untracked",
        other => status_label(other),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_branch_headers() {
        let mut info = GitInfo::default();
        parse_branch("## main...origin/main [ahead 2, behind 1]", &mut info);
        assert_eq!(info.branch.as_deref(), Some("main"));
        assert_eq!(info.upstream.as_deref(), Some("origin/main"));
        assert_eq!((info.ahead, info.behind), (2, 1));

        let mut info = GitInfo::default();
        parse_branch("## HEAD (no branch)", &mut info);
        assert_eq!(info.branch, None);

        let mut info = GitInfo::default();
        parse_branch("## No commits yet on trunk", &mut info);
        assert_eq!(info.branch.as_deref(), Some("trunk"));

        let mut info = GitInfo::default();
        parse_branch("## feature/x...origin/feature/x [gone]", &mut info);
        assert_eq!(info.branch.as_deref(), Some("feature/x"));
        assert_eq!(info.upstream, None);
    }

    #[test]
    fn parses_porcelain_z_output_with_renames() {
        let data = b"## main...origin/main [ahead 1]\0 M src/lib.rs\0?? notes/new file.md\0R  docs/new name.md\0docs/old name.md\0A  added.txt\0 D gone.txt\0UU merge.txt\0";
        let info = parse_status(Path::new("/repo"), data);
        assert!(info.is_repo);
        assert_eq!(info.branch.as_deref(), Some("main"));
        assert_eq!(info.ahead, 1);
        assert_eq!(info.status_of(Path::new("/repo/src/lib.rs")), Some('M'));
        assert_eq!(info.status_of(Path::new("/repo/notes/new file.md")), Some('?'));
        assert_eq!(info.status_of(Path::new("/repo/docs/new name.md")), Some('R'));
        assert_eq!(info.status_of(Path::new("/repo/docs/old name.md")), None, "rename source skipped");
        assert_eq!(info.status_of(Path::new("/repo/added.txt")), Some('A'));
        assert_eq!(info.status_of(Path::new("/repo/gone.txt")), Some('D'));
        assert_eq!(info.status_of(Path::new("/repo/merge.txt")), Some('U'));
        assert_eq!(info.changed_count(), 6);
        assert!(info.summary().contains('↑'));
        assert_eq!(badge_for('?'), Some("U"));
        assert_eq!(status_label('?'), "Untracked");
        assert_eq!(GitInfo::none(Path::new("/tmp")).summary(), "Not a repository");
    }

    fn git_available() -> bool {
        Command::new("git").arg("--version").stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).status().map(|s| s.success()).unwrap_or(false)
    }

    #[test]
    fn reads_a_real_repository_when_git_is_installed() {
        if !git_available() {
            eprintln!("skipping: git not available");
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let run = |args: &[&str]| {
            let st = Command::new("git")
                .arg("-C")
                .arg(root)
                .args(["-c", "user.name=Tester", "-c", "user.email=tester@example.invalid", "-c", "commit.gpgsign=false"])
                .args(args)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .unwrap();
            assert!(st.success(), "git {args:?} failed");
        };
        run(&["init", "-q", "-b", "main"]);
        std::fs::write(root.join("tracked.txt"), "one\n").unwrap();
        run(&["add", "tracked.txt"]);
        run(&["commit", "-q", "-m", "init"]);
        std::fs::write(root.join("tracked.txt"), "two\n").unwrap();
        std::fs::write(root.join("fresh.md"), "hi\n").unwrap();
        std::fs::create_dir_all(root.join("sub")).unwrap();
        std::fs::write(root.join("sub/inner.txt"), "x").unwrap();

        let top = repo_root(&root.join("sub")).unwrap();
        assert_eq!(top.canonicalize().unwrap(), root.canonicalize().unwrap());
        let info = status(root);
        assert!(info.is_repo, "expected a repo: {info:?}");
        assert_eq!(info.branch.as_deref(), Some("main"));
        assert_eq!(info.status_of(&root.join("tracked.txt")), Some('M'));
        assert_eq!(info.status_of(&root.join("fresh.md")), Some('?'));
        assert_eq!(status_for(&root.join("tracked.txt")).unwrap().1, 'M');
        // With --untracked-files=all, files inside untracked folders are listed.
        assert_eq!(status_for(&root.join("sub/inner.txt")).unwrap().1, '?');

        // A plain directory outside any repo is not a repository.
        let outside = tempfile::tempdir().unwrap();
        assert!(repo_root(outside.path()).is_none() || !status(outside.path()).is_repo);
    }
}
