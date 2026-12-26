//! Batch rename: rule pipeline with live plan preview, conflict detection and
//! two-phase application so swaps and cycles are safe.

use crate::history::RenamePair;
use crate::util::{lexists, split_ext, valid_file_name};
use regex::{NoExpand, RegexBuilder};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum CaseMode {
    #[default]
    None,
    Lower,
    Upper,
    Title,
    Sentence,
}

impl CaseMode {
    pub const ALL: [CaseMode; 5] = [CaseMode::None, CaseMode::Lower, CaseMode::Upper, CaseMode::Title, CaseMode::Sentence];

    pub fn label(self) -> &'static str {
        match self {
            CaseMode::None => "Unchanged",
            CaseMode::Lower => "lowercase",
            CaseMode::Upper => "UPPERCASE",
            CaseMode::Title => "Title Case",
            CaseMode::Sentence => "Sentence case",
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Numbering {
    pub start: u64,
    pub step: u64,
    pub padding: usize,
    pub at_start: bool,
    pub separator: String,
}

impl Default for Numbering {
    fn default() -> Self {
        Self { start: 1, step: 1, padding: 2, at_start: false, separator: " - ".into() }
    }
}

#[derive(Clone, Debug)]
pub struct RenameOptions {
    pub find: String,
    pub replace: String,
    pub use_regex: bool,
    pub match_case: bool,
    pub prefix: String,
    pub suffix: String,
    pub numbering: Option<Numbering>,
    pub case: CaseMode,
    pub include_extension: bool,
}

impl Default for RenameOptions {
    fn default() -> Self {
        Self {
            find: String::new(),
            replace: String::new(),
            use_regex: false,
            match_case: false,
            prefix: String::new(),
            suffix: String::new(),
            numbering: None,
            case: CaseMode::None,
            include_extension: false,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct RenamePlanItem {
    pub from: PathBuf,
    /// Proposed new name (may be empty or invalid if there was an error).
    pub new_name: String,
    pub to: PathBuf,
    pub changed: bool,
    /// Human-readable problem preventing this rename from being applied.
    pub conflict: Option<String>,
}

impl RenamePlanItem {
    pub fn applyable(&self) -> bool {
        self.changed && self.conflict.is_none()
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct RenamePlan {
    pub items: Vec<RenamePlanItem>,
    pub error: Option<String>,
}

impl RenamePlan {
    pub fn applyable_count(&self) -> usize {
        if self.error.is_some() {
            0
        } else {
            self.items.iter().filter(|i| i.applyable()).count()
        }
    }

    pub fn has_conflicts(&self) -> bool {
        self.error.is_some() || self.items.iter().any(|i| i.conflict.is_some())
    }
}

fn to_word_case(s: &str, sentence: bool) -> String {
    let mut out = String::with_capacity(s.len());
    let mut new_word = true;
    let mut first_letter_done = false;
    for ch in s.chars() {
        if sentence {
            if ch.is_alphabetic() {
                if !first_letter_done {
                    out.extend(ch.to_uppercase());
                    first_letter_done = true;
                } else {
                    out.extend(ch.to_lowercase());
                }
            } else {
                out.push(ch);
            }
        } else if ch.is_alphanumeric() {
            if new_word {
                out.extend(ch.to_uppercase());
            } else {
                out.extend(ch.to_lowercase());
            }
            new_word = false;
        } else {
            out.push(ch);
            new_word = true;
        }
    }
    out
}

fn apply_case(text: &str, mode: CaseMode) -> String {
    match mode {
        CaseMode::None => text.to_string(),
        CaseMode::Lower => text.to_lowercase(),
        CaseMode::Upper => text.to_uppercase(),
        CaseMode::Title => to_word_case(text, false),
        CaseMode::Sentence => to_word_case(text, true),
    }
}

/// Compute the new name for one item, preserving the extension unless asked.
pub fn renamed_name(
    name: &str,
    is_dir: bool,
    index: usize,
    options: &RenameOptions,
) -> Result<String, String> {
    let (stem, ext) = if !is_dir && !options.include_extension { split_ext(name) } else { (name, "") };

    let mut result = if options.find.is_empty() {
        stem.to_string()
    } else if options.use_regex {
        let re = RegexBuilder::new(&options.find)
            .case_insensitive(!options.match_case)
            .build()
            .map_err(|e| format!("Invalid regular expression: {e}"))?;
        re.replace_all(stem, options.replace.as_str()).into_owned()
    } else if options.match_case {
        stem.replace(&options.find, &options.replace)
    } else {
        let re = RegexBuilder::new(&regex::escape(&options.find))
            .case_insensitive(true)
            .build()
            .map_err(|e| e.to_string())?;
        re.replace_all(stem, NoExpand(&options.replace)).into_owned()
    };

    result = apply_case(&result, options.case);
    result = format!("{}{}{}", options.prefix, result, options.suffix);

    if let Some(num) = &options.numbering {
        let value = num.start.saturating_add(num.step.saturating_mul(index as u64));
        let number = if num.padding == 0 {
            value.to_string()
        } else {
            format!("{:0width$}", value, width = num.padding)
        };
        result = if num.at_start {
            format!("{number}{}{result}", num.separator)
        } else {
            format!("{result}{}{number}", num.separator)
        };
    }

    let new_name = format!("{result}{ext}");
    if new_name.trim().is_empty() {
        return Err("Name cannot be empty".into());
    }
    if !valid_file_name(&new_name) {
        return Err("Name contains characters that aren't allowed".into());
    }
    Ok(new_name)
}

/// Build a full rename preview for the given paths/names.
pub fn plan_renames(paths: &[PathBuf], options: &RenameOptions) -> RenamePlan {
    let mut items: Vec<RenamePlanItem> = Vec::with_capacity(paths.len());
    for (index, path) in paths.iter().enumerate() {
        let original = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let is_dir = fs::symlink_metadata(path).map(|m| m.is_dir()).unwrap_or(false);
        let parent = path.parent().unwrap_or_else(|| Path::new("."));
        match renamed_name(&original, is_dir, index, options) {
            Ok(new_name) => {
                let to = parent.join(&new_name);
                let changed = new_name != original;
                items.push(RenamePlanItem { from: path.clone(), new_name, to, changed, conflict: None });
            }
            Err(message) => items.push(RenamePlanItem {
                from: path.clone(),
                new_name: String::new(),
                to: path.clone(),
                changed: true,
                conflict: Some(message),
            }),
        }
    }

    let sources: HashSet<PathBuf> = paths.iter().cloned().collect();
    let unchanged_names: HashSet<PathBuf> = items
        .iter()
        .filter(|i| !i.changed && i.conflict.is_none())
        .map(|i| i.from.clone())
        .collect();
    let mut target_counts: HashMap<String, usize> = HashMap::new();
    for item in &items {
        if item.changed && item.conflict.is_none() {
            *target_counts.entry(item.new_name.to_lowercase()).or_default() += 1;
        }
    }
    let mut duplicates: HashSet<PathBuf> = HashSet::new();
    for item in &items {
        if item.conflict.is_none() && item.changed && target_counts.get(&item.new_name.to_lowercase()).copied().unwrap_or(0) > 1 {
            duplicates.insert(item.to.clone());
        }
    }

    for item in &mut items {
        if item.conflict.is_some() || !item.changed {
            continue;
        }
        if duplicates.contains(&item.to) {
            item.conflict = Some(format!("Another item is also named “{}”", item.new_name));
        } else if lexists(&item.to) && !sources.contains(&item.to) {
            item.conflict = Some(format!("“{}” already exists", item.new_name));
        } else if unchanged_names.contains(&item.to) {
            item.conflict = Some(format!("“{}” is also the name of an unchanged item", item.new_name));
        }
    }
    RenamePlan { items, error: None }
}

#[derive(Debug)]
enum Stage {
    /// Parked at a temporary name while other items are moved out of the way.
    Temp,
    Final,
}

/// Apply a conflict-free plan using temporary names so swaps and chains work.
/// Returns the (before, after) pairs actually renamed.
pub fn apply_rename_plan(plan: &RenamePlan) -> io::Result<Vec<RenamePair>> {
    if let Some(err) = &plan.error {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, err.clone()));
    }
    if plan.has_conflicts() {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "Resolve the highlighted conflicts first"));
    }
    apply_pairs(&plan.items.iter().filter(|i| i.applyable()).map(|i| (i.from.clone(), i.to.clone())).collect::<Vec<_>>())
}

/// Rename a set of (from, to) pairs in two phases, all or nothing where possible.
pub fn apply_pairs(pairs: &[(PathBuf, PathBuf)]) -> io::Result<Vec<RenamePair>> {
    let mut pairs: Vec<(PathBuf, PathBuf)> = pairs.iter().filter(|(f, t)| f != t).cloned().collect();
    if pairs.is_empty() {
        return Ok(Vec::new());
    }
    let source_set: HashSet<PathBuf> = pairs.iter().map(|(f, _)| f.clone()).collect();
    for (from, to) in &pairs {
        match fs::symlink_metadata(from) {
            Ok(meta) => {
                if meta.file_type().is_symlink() || meta.is_dir() {
                    // Symlinks/dirs can be renamed; only the destination matters.
                }
            }
            Err(err) => return Err(io::Error::new(err.kind(), format!("“{}” is no longer there", from.display()))),
        }
        if to.file_name().map(|n| n.to_string_lossy().is_empty()).unwrap_or(true) {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "A new name is empty"));
        }
        if lexists(to) && !source_set.contains(to) {
            return Err(io::Error::new(io::ErrorKind::AlreadyExists, format!("“{}” already exists", to.display())));
        }
    }
    // Stable order, dedupe identical targets.
    pairs.sort_by(|a, b| a.1.cmp(&b.1));
    let mut seen_targets: HashSet<&PathBuf> = HashSet::new();
    for (_, to) in &pairs {
        if !seen_targets.insert(to) {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, format!("Duplicate target “{}”", to.display())));
        }
    }

    let mut originals: Vec<PathBuf> = Vec::with_capacity(pairs.len());
    let mut temps: Vec<PathBuf> = Vec::with_capacity(pairs.len());
    let mut stages: Vec<Stage> = Vec::with_capacity(pairs.len());
    let pid = std::process::id();
    let mut counter = 0u64;
    // Phase 1: move every source to a temporary sibling.
    for (from, _) in &pairs {
        let parent = from.parent().unwrap_or_else(|| Path::new("."));
        let stem = from.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "item".into());
        let temp = loop {
            counter += 1;
            let candidate = parent.join(format!(".filez-rename-{pid}-{counter}-{stem}.tmp"));
            if !lexists(&candidate) {
                break candidate;
            }
        };
        if let Err(err) = fs::rename(from, &temp) {
            // Roll back anything already staged.
            for (i, stage) in stages.iter().enumerate().rev() {
                if matches!(stage, Stage::Temp) {
                    let _ = fs::rename(&temps[i], &originals[i]);
                }
            }
            return Err(err);
        }
        originals.push(from.clone());
        temps.push(temp.clone());
        stages.push(Stage::Temp);
    }
    // Phase 2: move temporary names to their final places.
    for i in 0..pairs.len() {
        let (_, to) = &pairs[i];
        if let Err(err) = fs::rename(&temps[i], to) {
            // Try to put everything back.
            for j in (0..i).rev() {
                if matches!(stages[j], Stage::Final) {
                    let _ = fs::rename(&pairs[j].1, &temps[j]);
                    stages[j] = Stage::Temp;
                }
            }
            for j in (0..pairs.len()).rev() {
                if matches!(stages[j], Stage::Temp) {
                    let _ = fs::rename(&temps[j], &originals[j]);
                }
            }
            return Err(err);
        }
        stages[i] = Stage::Final;
    }
    Ok(pairs.into_iter().map(|(before, after)| RenamePair { before, after }).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn files(names: &[&str]) -> (tempfile::TempDir, Vec<PathBuf>) {
        let dir = tempfile::tempdir().unwrap();
        let paths = names
            .iter()
            .map(|n| {
                let path = dir.path().join(n);
                if !n.contains('.') || n.ends_with("/") {
                    fs::create_dir_all(&path).unwrap();
                } else {
                    fs::write(&path, "x").unwrap();
                }
                path
            })
            .collect();
        (dir, paths)
    }

    #[test]
    fn replace_prefix_suffix_and_case_preserve_extension() {
        let (_dir, paths) = files(&["holiday photo.JPG", "holiday video.MP4"]);
        let opts = RenameOptions {
            find: "holiday".into(),
            replace: "summer".into(),
            prefix: "2026 ".into(),
            suffix: " final".into(),
            case: CaseMode::Lower,
            ..Default::default()
        };
        let plan = plan_renames(&paths, &opts);
        assert!(!plan.has_conflicts());
        assert_eq!(plan.items[0].new_name, "2026 summer photo final.JPG");
        assert_eq!(plan.items[1].new_name, "2026 summer video final.MP4");
        assert_eq!(plan.applyable_count(), 2);

        let opts = RenameOptions { case: CaseMode::Title, ..Default::default() };
        let plan = plan_renames(&paths[..1], &opts);
        assert_eq!(plan.items[0].new_name, "Holiday Photo.JPG");

        let opts = RenameOptions { include_extension: true, case: CaseMode::Lower, ..Default::default() };
        let plan = plan_renames(&paths[..1], &opts);
        assert_eq!(plan.items[0].new_name, "holiday photo.jpg");
    }

    #[test]
    fn regex_and_numbering_work() {
        let (_dir, paths) = files(&["IMG_1001.jpg", "IMG_1002.jpg", "notes.txt"]);
        let opts = RenameOptions {
            find: r"^IMG_(\d+)$".into(),
            replace: "Photo_$1".into(),
            use_regex: true,
            numbering: Some(Numbering { start: 5, step: 5, padding: 3, at_start: true, separator: "-".into() }),
            ..Default::default()
        };
        let plan = plan_renames(&paths[..2], &opts);
        assert_eq!(plan.items[0].new_name, "005-Photo_1001.jpg");
        assert_eq!(plan.items[1].new_name, "010-Photo_1002.jpg");

        let opts = RenameOptions {
            find: "img_".into(),
            replace: "X".into(),
            match_case: false,
            ..Default::default()
        };
        assert_eq!(plan_renames(&paths[..1], &opts).items[0].new_name, "X1001.jpg");
        let opts = RenameOptions { find: "img_".into(), replace: "X".into(), match_case: true, ..Default::default() };
        assert!(!plan_renames(&paths[..1], &opts).items[0].changed);

        let opts = RenameOptions { find: "(".into(), use_regex: true, ..Default::default() };
        let plan = plan_renames(&paths[..1], &opts);
        assert!(plan.items[0].conflict.as_ref().unwrap().contains("Invalid regular expression"));
    }

    #[test]
    fn flags_duplicates_and_existing_outsiders_but_allows_swaps() {
        // Existing outsider conflict.
        let (_d1, p1) = files(&["one.txt", "target.txt"]);
        fs::write(p1[0].parent().unwrap().join("target.txt"), "occupied").unwrap();
        let opts = RenameOptions { find: "one".into(), replace: "target".into(), ..Default::default() };
        let plan = plan_renames(&p1[..1], &opts);
        assert!(plan.items[0].conflict.as_ref().unwrap().contains("already exists"));

        // Duplicate targets among the selected items.
        let (_d2, p2) = files(&["img1.jpg", "img2.jpg"]);
        let opts = RenameOptions { find: r"\d+".into(), replace: "".into(), use_regex: true, ..Default::default() };
        let plan = plan_renames(&p2, &opts);
        assert_eq!(plan.items[0].new_name, "img.jpg");
        assert_eq!(plan.items[1].new_name, "img.jpg");
        assert!(plan.has_conflicts());
        assert!(
            plan.items.iter().all(|i| i.conflict.as_ref().unwrap().contains("also named")),
            "{:?}",
            plan.items
        );

        // Renaming one item onto another selected item that keeps its name.
        let (_d3, p3) = files(&["a1.txt", "a2.txt"]);
        let opts = RenameOptions { find: "a1".into(), replace: "a2".into(), ..Default::default() };
        let plan = plan_renames(&p3, &opts);
        assert!(
            plan.items[0].conflict.as_ref().unwrap().contains("unchanged"),
            "{:?}",
            plan.items[0].conflict
        );
        assert!(plan.items[1].conflict.is_none() && !plan.items[1].changed);

        // A fresh target that collides with nothing is fine.
        let (_d4, p4) = files(&["draft.txt", "notes.txt"]);
        let opts = RenameOptions { find: "draft".into(), replace: "final".into(), ..Default::default() };
        let plan = plan_renames(&p4[..1], &opts);
        assert!(plan.items[0].conflict.is_none());
        assert_eq!(plan.items[0].new_name, "final.txt");

        // Swapping two selected names is allowed: both targets are vacated by
        // selected items, so the planner only flags genuine collisions.
        let (_d5, p5) = files(&["one.txt", "two.txt"]);
        let opts = RenameOptions {
            find: r"^(one|two)$".into(),
            replace: "x".into(),
            use_regex: true,
            numbering: Some(Numbering { start: 1, step: 1, padding: 0, at_start: true, separator: "-".into() }),
            ..Default::default()
        };
        let plan = plan_renames(&p5, &opts);
        assert_eq!(plan.items[0].new_name, "1-x.txt");
        assert_eq!(plan.items[1].new_name, "2-x.txt");
        assert!(!plan.has_conflicts(), "{:?}", plan.items);
    }

    #[test]
    fn swap_and_chain_apply_atomically() {
        let (dir, paths) = files(&["a.txt", "b.txt"]);
        fs::write(&paths[0], "content A").unwrap();
        fs::write(&paths[1], "content B").unwrap();
        let target_for = |p: &Path, new: &str| p.parent().unwrap().join(new);
        let swap = vec![
            (paths[0].clone(), target_for(&paths[0], "b.txt")),
            (paths[1].clone(), target_for(&paths[1], "a.txt")),
        ];
        let pairs = apply_pairs(&swap).unwrap();
        assert_eq!(pairs.len(), 2);
        assert_eq!(fs::read_to_string(dir.path().join("a.txt")).unwrap(), "content B");
        assert_eq!(fs::read_to_string(dir.path().join("b.txt")).unwrap(), "content A");

        let (_d2, p2) = files(&["1.txt", "2.txt", "3.txt"]);
        let chain = vec![
            (p2[0].clone(), p2[0].parent().unwrap().join("2.txt")),
            (p2[1].clone(), p2[1].parent().unwrap().join("3.txt")),
            (p2[2].clone(), p2[2].parent().unwrap().join("4.txt")),
        ];
        apply_pairs(&chain).unwrap();
        let d2 = p2[0].parent().unwrap();
        assert!(d2.join("4.txt").exists());
        assert!(d2.join("3.txt").exists());
        assert!(d2.join("2.txt").exists());
        assert!(!d2.join("1.txt").exists());
    }

    #[test]
    fn plan_applies_and_reports_conflicts_cleanly() {
        let (dir, paths) = files(&["draft one.md", "draft two.md"]);
        let opts = RenameOptions { find: "draft".into(), replace: "final".into(), ..Default::default() };
        let plan = plan_renames(&paths, &opts);
        assert_eq!(plan.applyable_count(), 2);
        let pairs = apply_rename_plan(&plan).unwrap();
        assert_eq!(pairs.len(), 2);
        assert!(dir.path().join("final one.md").exists());
        assert!(dir.path().join("final two.md").exists());
        assert!(!paths[0].exists());

        // Invalid names become item conflicts, not panics.
        let opts = RenameOptions { prefix: "bad/name ".into(), ..Default::default() };
        let plan = plan_renames(&paths[..1], &opts);
        assert!(plan.has_conflicts());
        assert!(apply_rename_plan(&plan).is_err());
    }

    #[test]
    fn folders_and_dotfiles_are_handled() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("my.folder");
        fs::create_dir_all(&folder).unwrap();
        let dot = dir.path().join(".gitignore");
        fs::write(&dot, "x").unwrap();
        let opts = RenameOptions { prefix: "x-".into(), case: CaseMode::Upper, ..Default::default() };
        let plan = plan_renames(&[folder.clone(), dot.clone()], &opts);
        assert_eq!(plan.items[0].new_name, "x-MY.FOLDER");
        assert_eq!(plan.items[1].new_name, "x-.GITIGNORE");
    }
}
