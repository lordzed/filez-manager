//! Disk usage tree scanning and squarified treemap layout.

use crate::model::FileKind;
use crate::sizes::{dir_size_cancellable, dir_size};
use crate::util::normalized_ext;
use rayon::prelude::*;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Rect {
    pub fn new(x: f32, y: f32, w: f32, h: f32) -> Self {
        Self { x, y, w, h }
    }

    pub fn from_size(w: f32, h: f32) -> Self {
        Self { x: 0.0, y: 0.0, w, h }
    }

    pub fn contains(&self, x: f32, y: f32) -> bool {
        x >= self.x && y >= self.y && x <= self.x + self.w && y <= self.y + self.h
    }

    pub fn area(&self) -> f32 {
        self.w.max(0.0) * self.h.max(0.0)
    }

    pub fn inset(&self, amount: f32) -> Rect {
        let amount = amount.min(self.w * 0.5).min(self.h * 0.5).max(0.0);
        Rect { x: self.x + amount, y: self.y + amount, w: self.w - amount * 2.0, h: self.h - amount * 2.0 }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TreemapCell {
    /// Index into the original `sizes` slice.
    pub index: usize,
    pub rect: Rect,
}

/// Squarified treemap layout. `sizes` may include zeros (which receive no
/// rectangle). Returned cells cover the bounds exactly for positive sizes.
pub fn squarify(sizes: &[f64], bounds: Rect) -> Vec<TreemapCell> {
    if sizes.is_empty() || bounds.w <= 0.0 || bounds.h <= 0.0 {
        return Vec::new();
    }
    let total: f64 = sizes.iter().filter(|s| s.is_finite() && **s > 0.0).sum();
    if total <= 0.0 {
        return Vec::new();
    }
    let scale = (bounds.w as f64 * bounds.h as f64) / total;
    let mut order: Vec<usize> = (0..sizes.len()).filter(|i| sizes[*i].is_finite() && sizes[*i] > 0.0).collect();
    order.sort_by(|a, b| sizes[*b].partial_cmp(&sizes[*a]).unwrap_or(std::cmp::Ordering::Equal));
    let areas: Vec<f64> = order.iter().map(|i| sizes[*i] * scale).collect();

    let mut cells: Vec<TreemapCell> = Vec::with_capacity(order.len());
    let mut remaining = bounds;
    let mut start = 0usize;

    while start < areas.len() {
        let side = remaining.w.min(remaining.h) as f64;
        let mut end = start + 1;
        let mut best = worst_ratio(&areas[start..end], side);
        while end < areas.len() {
            let candidate = worst_ratio(&areas[start..=end], side);
            if candidate > best * 1.0001 {
                break;
            }
            best = candidate;
            end += 1;
        }
        layout_row(
            &order[start..end],
            &areas[start..end],
            remaining,
            &mut cells,
        );
        let row_area: f64 = areas[start..end].iter().sum();
        if remaining.w >= remaining.h {
            // Row is a column on the left.
            let strip_w = if remaining.h > 0.0 { (row_area / remaining.h as f64) as f32 } else { 0.0 };
            let strip_w = strip_w.min(remaining.w);
            remaining = Rect { x: remaining.x + strip_w, y: remaining.y, w: (remaining.w - strip_w).max(0.0), h: remaining.h };
        } else {
            let strip_h = if remaining.w > 0.0 { (row_area / remaining.w as f64) as f32 } else { 0.0 };
            let strip_h = strip_h.min(remaining.h);
            remaining = Rect { x: remaining.x, y: remaining.y + strip_h, w: remaining.w, h: (remaining.h - strip_h).max(0.0) };
        }
        start = end;
    }
    cells
}

fn worst_ratio(row_areas: &[f64], side: f64) -> f64 {
    let sum: f64 = row_areas.iter().sum();
    if sum <= 0.0 || side <= 0.0 {
        return f64::INFINITY;
    }
    let max = row_areas.iter().cloned().fold(0.0f64, f64::max);
    let min = row_areas.iter().cloned().fold(f64::INFINITY, f64::min);
    let side2 = side * side;
    1.0f64.max((side2 * max / (sum * sum)).max((sum * sum) / (side2 * min)))
}

fn layout_row(order: &[usize], areas: &[f64], remaining: Rect, cells: &mut Vec<TreemapCell>) {
    let sum: f64 = areas.iter().sum();
    if sum <= 0.0 {
        return;
    }
    if remaining.w >= remaining.h {
        let strip_w = ((sum / remaining.h.max(1e-6) as f64) as f32).min(remaining.w);
        let mut y = remaining.y;
        for (idx, area) in order.iter().zip(areas.iter()) {
            let h = if sum > 0.0 { (remaining.h as f64 * area / sum) as f32 } else { 0.0 };
            let h = h.min((remaining.y + remaining.h - y).max(0.0));
            cells.push(TreemapCell { index: *idx, rect: Rect { x: remaining.x, y, w: strip_w, h } });
            y += h;
        }
    } else {
        let strip_h = ((sum / remaining.w.max(1e-6) as f64) as f32).min(remaining.h);
        let mut x = remaining.x;
        for (idx, area) in order.iter().zip(areas.iter()) {
            let w = if sum > 0.0 { (remaining.w as f64 * area / sum) as f32 } else { 0.0 };
            let w = w.min((remaining.x + remaining.w - x).max(0.0));
            cells.push(TreemapCell { index: *idx, rect: Rect { x, y: remaining.y, w, h: strip_h } });
            x += w;
        }
    }
}

/// A node in the disk usage tree. Full sizes are always exact; `children` is
/// truncated by depth and by item count, with the remainder aggregated.
#[derive(Clone, Debug)]
pub struct DiskNode {
    pub path: PathBuf,
    pub name: String,
    pub is_dir: bool,
    pub kind: FileKind,
    pub extension: String,
    pub size: u64,
    pub children: Vec<DiskNode>,
    pub other_size: u64,
    pub other_count: usize,
    pub file_count: usize,
    pub dir_count: usize,
}

impl DiskNode {
    /// Treemap inputs: children followed by a synthetic aggregate cell for the
    /// remaining smaller items, when present.
    pub fn treemap_items(&self) -> Vec<(String, u64, Option<usize>, bool)> {
        let mut items: Vec<(String, u64, Option<usize>, bool)> = self
            .children
            .iter()
            .enumerate()
            .map(|(i, c)| (c.name.clone(), c.size, Some(i), c.is_dir))
            .collect();
        if self.other_count > 0 && self.other_size > 0 {
            items.push((format!("{} smaller items", self.other_count), self.other_size, None, false));
        }
        items
    }
}

#[derive(Clone, Copy, Debug)]
pub struct DiskScanOptions {
    /// How many levels of children to keep beneath the root (1 = direct entries only).
    pub depth: usize,
    /// Maximum children kept per directory; the rest are aggregated.
    pub max_children: usize,
}

impl Default for DiskScanOptions {
    fn default() -> Self {
        Self { depth: 4, max_children: 160 }
    }
}

/// Scan a directory into a disk usage tree. Sizes are exact across the whole
/// subtree; child lists stop after `depth` levels and `max_children` entries.
pub fn scan_disk_tree(root: &Path, options: DiskScanOptions, cancel: &AtomicBool) -> DiskNode {
    let meta = fs::symlink_metadata(root).ok();
    let name = root
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| root.to_string_lossy().into_owned());
    let is_dir = meta.as_ref().map(|m| m.is_dir() && !m.file_type().is_symlink()).unwrap_or(false);
    let extension = normalized_ext(&name);
    let kind = FileKind::from_name(&name, is_dir, false);
    if !is_dir {
        let size = meta.map(|m| if m.is_dir() { 0 } else { m.len() }).unwrap_or(0);
        return DiskNode {
            path: root.to_path_buf(),
            name,
            is_dir,
            kind,
            extension,
            size,
            children: Vec::new(),
            other_size: 0,
            other_count: 0,
            file_count: if is_dir { 0 } else { 1 },
            dir_count: 0,
        };
    }
    let (size, children, other_size, other_count, file_count, dir_count) =
        scan_dir(root, options.depth, options.max_children, cancel);
    DiskNode {
        path: root.to_path_buf(),
        name,
        is_dir: true,
        kind,
        extension,
        size,
        children,
        other_size,
        other_count,
        file_count,
        dir_count,
    }
}

struct DirScan {
    size: u64,
    children: Vec<DiskNode>,
    other_size: u64,
    other_count: usize,
    file_count: usize,
    dir_count: usize,
}

fn scan_dir(dir: &Path, depth: usize, max_children: usize, cancel: &AtomicBool) -> (u64, Vec<DiskNode>, u64, usize, usize, usize) {
    let scan = scan_dir_inner(dir, depth, max_children, cancel);
    (scan.size, scan.children, scan.other_size, scan.other_count, scan.file_count, scan.dir_count)
}

fn scan_dir_inner(dir: &Path, depth: usize, max_children: usize, cancel: &AtomicBool) -> DirScan {
    let mut empty = DirScan { size: 0, children: Vec::new(), other_size: 0, other_count: 0, file_count: 0, dir_count: 0 };
    if cancel.load(Ordering::Relaxed) {
        return empty;
    }
    let Ok(read) = fs::read_dir(dir) else { return empty };
    let paths: Vec<PathBuf> = read.flatten().map(|e| e.path()).collect();
    let scanned: Vec<(DiskNode, DirScan)> = paths
        .par_iter()
        .filter(|_| !cancel.load(Ordering::Relaxed))
        .map(|path| scan_child(path, depth, max_children, cancel))
        .collect();

    let mut children: Vec<DiskNode> = Vec::new();
    let mut all: Vec<(String, u64, Option<DiskNode>)> = Vec::new();
    let mut file_count = 0usize;
    let mut dir_count = 0usize;
    let mut total = 0u64;
    for (node, stats) in scanned {
        total = total.saturating_add(node.size);
        file_count += stats.file_count;
        dir_count += stats.dir_count;
        all.push((node.name.clone(), node.size, Some(node)));
    }
    all.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    let mut other_size = 0u64;
    let mut other_count = 0usize;
    for (i, (_, size, node)) in all.into_iter().enumerate() {
        if i < max_children {
            if let Some(node) = node {
                if depth > 0 {
                    // `scan_child` already built children within the remaining depth.
                    children.push(node);
                }
            }
        } else {
            other_size = other_size.saturating_add(size);
            other_count += 1;
        }
    }
    // Keep children only when requested at this level.
    if depth == 0 {
        children.clear();
    }
    empty.size = total;
    empty.children = children;
    empty.other_size = other_size;
    empty.other_count = other_count;
    empty.file_count = file_count;
    empty.dir_count = dir_count;
    empty
}

fn scan_child(path: &Path, parent_depth: usize, max_children: usize, cancel: &AtomicBool) -> (DiskNode, DirScan) {
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let Ok(meta) = fs::symlink_metadata(path) else {
        let empty = DirScan { size: 0, children: Vec::new(), other_size: 0, other_count: 0, file_count: 0, dir_count: 0 };
        return (
            DiskNode {
                path: path.to_path_buf(),
                name,
                is_dir: false,
                kind: FileKind::Other,
                extension: String::new(),
                size: 0,
                children: Vec::new(),
                other_size: 0,
                other_count: 0,
                file_count: 0,
                dir_count: 0,
            },
            empty,
        );
    };
    let is_dir = meta.is_dir() && !meta.file_type().is_symlink();
    let extension = normalized_ext(&name);
    let kind = if meta.file_type().is_symlink() { FileKind::Symlink } else { FileKind::from_name(&name, is_dir, false) };
    if is_dir {
        let child_depth = parent_depth.saturating_sub(1);
        let stats = scan_dir_inner(path, child_depth, max_children, cancel);
        let node = DiskNode {
            path: path.to_path_buf(),
            name,
            is_dir: true,
            kind,
            extension,
            size: stats.size,
            children: if parent_depth > 0 { stats.children.clone() } else { Vec::new() },
            other_size: stats.other_size,
            other_count: stats.other_count,
            file_count: stats.file_count,
            dir_count: stats.dir_count,
        };
        // The child contributes 1 directory to its parent, plus nested counts below.
        let summary = DirScan {
            size: stats.size,
            children: Vec::new(),
            other_size: 0,
            other_count: 0,
            file_count: stats.file_count,
            dir_count: stats.dir_count + 1,
        };
        (node, summary)
    } else {
        let size = if meta.file_type().is_symlink() { 0 } else { meta.len() };
        let node = DiskNode {
            path: path.to_path_buf(),
            name,
            is_dir: false,
            kind,
            extension,
            size,
            children: Vec::new(),
            other_size: 0,
            other_count: 0,
            file_count: 1,
            dir_count: 0,
        };
        let summary = DirScan { size, children: Vec::new(), other_size: 0, other_count: 0, file_count: 1, dir_count: 0 };
        (node, summary)
    }
}

/// Convenience: exact size of a folder tree (same rules as `sizes::dir_size`).
pub fn folder_size(path: &Path, cancel: &AtomicBool) -> u64 {
    dir_size_cancellable(path, cancel).unwrap_or(0)
}

/// Ensure treemap sizes are never negative and stay sorted for display.
pub fn sorted_items(items: &[(String, u64)]) -> Vec<usize> {
    let mut idx: Vec<usize> = (0..items.len()).collect();
    idx.sort_by(|a, b| items[*b].1.cmp(&items[*a].1));
    idx
}

/// Quick sanity check used by the inspector for single folders without a full
/// tree scan.
pub fn measure(path: &Path) -> u64 {
    dir_size(path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn area(cells: &[TreemapCell]) -> f32 {
        cells.iter().map(|c| c.rect.area()).sum()
    }

    #[test]
    fn squarify_fills_bounds_proportionally() {
        let bounds = Rect::from_size(400.0, 200.0);
        let sizes = [50.0, 25.0, 15.0, 10.0];
        let cells = squarify(&sizes, bounds);
        assert_eq!(cells.len(), 4);
        assert!((area(&cells) - bounds.area()).abs() < 1.0, "area {}", area(&cells));
        let total: f64 = sizes.iter().sum();
        for cell in &cells {
            let expected = bounds.area() as f64 * sizes[cell.index] / total;
            assert!((cell.rect.area() as f64 - expected).abs() < expected * 0.02 + 1.0);
            assert!(cell.rect.x >= bounds.x - 0.01 && cell.rect.y >= bounds.y - 0.01);
            assert!(cell.rect.x + cell.rect.w <= bounds.x + bounds.w + 0.01);
            assert!(cell.rect.y + cell.rect.h <= bounds.y + bounds.h + 0.01);
        }
        // Largest item should own the largest rectangle.
        let largest = cells.iter().max_by(|a, b| a.rect.area().partial_cmp(&b.rect.area()).unwrap()).unwrap();
        assert_eq!(largest.index, 0);
    }

    #[test]
    fn squarify_is_square_like_for_equal_items() {
        let bounds = Rect::from_size(300.0, 300.0);
        let sizes = [1.0; 9];
        let cells = squarify(&sizes, bounds);
        assert_eq!(cells.len(), 9);
        assert!((area(&cells) - 90_000.0).abs() < 2.0);
        for cell in cells {
            let ratio = cell.rect.w.max(cell.rect.h) / cell.rect.w.min(cell.rect.h).max(0.001);
            assert!(ratio < 1.6, "ratio {ratio}");
        }
    }

    #[test]
    fn squarify_handles_zeros_and_empty() {
        assert!(squarify(&[], Rect::from_size(10.0, 10.0)).is_empty());
        assert!(squarify(&[0.0, 0.0], Rect::from_size(10.0, 10.0)).is_empty());
        let cells = squarify(&[5.0, 0.0, 5.0], Rect::from_size(100.0, 100.0));
        assert_eq!(cells.len(), 2);
        assert_eq!(cells[0].rect.w, 100.0);
        // Indices refer to the original slice.
        assert!(cells.iter().all(|c| c.index == 0 || c.index == 2));
    }

    #[test]
    fn scan_tree_sizes_match_exact_folder_size() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir_all(dir.path().join("big/nested")).unwrap();
        fs::create_dir_all(dir.path().join("small")).unwrap();
        fs::write(dir.path().join("big/a.bin"), vec![1u8; 600]).unwrap();
        fs::write(dir.path().join("big/nested/b.bin"), vec![2u8; 400]).unwrap();
        fs::write(dir.path().join("small/c.bin"), vec![3u8; 50]).unwrap();
        fs::write(dir.path().join("root.txt"), vec![4u8; 25]).unwrap();

        let cancel = AtomicBool::new(false);
        let tree = scan_disk_tree(dir.path(), DiskScanOptions::default(), &cancel);
        assert_eq!(tree.size, dir_size(dir.path()));
        assert_eq!(tree.size, 1075);
        assert_eq!(tree.children.len(), 3);
        assert_eq!(tree.children[0].name, "big");
        assert_eq!(tree.children[0].size, 1000);
        // Children are ordered largest first.
        assert_eq!(tree.children[0].children.len(), 2);
        assert_eq!(tree.children[0].children[0].name, "a.bin");
        assert_eq!(tree.children[0].children[1].name, "nested");
        assert_eq!(tree.children[0].children[1].children[0].name, "b.bin");
        assert_eq!(tree.file_count, 4);
        assert_eq!(tree.dir_count, 3, "big, nested and small");

        // Truncation keeps exact totals and aggregates the remainder.
        let opts = DiskScanOptions { depth: 1, max_children: 1 };
        let tree = scan_disk_tree(dir.path(), opts, &cancel);
        assert_eq!(tree.size, 1075);
        assert_eq!(tree.children.len(), 1);
        assert_eq!(tree.other_count, 2);
        assert_eq!(tree.other_size, 75);
        assert!(tree.children[0].children.is_empty());
    }

    #[test]
    fn scan_ignores_symlink_targets() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("target");
        fs::create_dir_all(&target).unwrap();
        fs::write(target.join("data.bin"), vec![0u8; 120]).unwrap();
        let root = dir.path().join("root");
        fs::create_dir_all(&root).unwrap();
        fs::write(root.join("file.bin"), vec![0u8; 20]).unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(&target, root.join("link")).unwrap();
        let tree = scan_disk_tree(&root, DiskScanOptions::default(), &AtomicBool::new(false));
        assert_eq!(tree.size, 20);
    }
}
