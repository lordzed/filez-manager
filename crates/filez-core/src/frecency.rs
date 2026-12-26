//! Frequency + recency ranking for folders, files and commands.

use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct FrecencyEntry {
    pub count: u32,
    pub last_used: u64,
}

/// A small persistent usage table. Scores decay with age (half-life style
/// buckets matching Finder habits): fresh visits count up to 4x, old ones fade.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Frecency {
    entries: HashMap<String, FrecencyEntry>,
}

impl Frecency {
    pub fn record(&mut self, path: &Path, now: u64) {
        self.record_key(&path_key(path), now);
    }

    pub fn record_key(&mut self, key: &str, now: u64) {
        let entry = self.entries.entry(key.to_string()).or_default();
        entry.count = entry.count.saturating_add(1).min(10_000);
        entry.last_used = now;
    }

    pub fn weight(&self, path: &Path, now: u64) -> f64 {
        self.entries.get(&path_key(path)).map(|e| score(e, now)).unwrap_or(0.0)
    }

    pub fn score_of(&self, key: &str, now: u64) -> f64 {
        self.entries.get(key).map(|e| score(e, now)).unwrap_or(0.0)
    }

    /// Most relevant paths first. `limit` caps the result.
    pub fn top(&self, now: u64, limit: usize) -> Vec<(PathBuf, f64)> {
        let mut scored: Vec<(PathBuf, f64)> = self
            .entries
            .iter()
            .map(|(k, e)| (PathBuf::from(k), score(e, now)))
            .collect();
        scored.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal).then_with(|| a.0.cmp(&b.0)));
        scored.truncate(limit);
        scored
    }

    pub fn contains(&self, path: &Path) -> bool {
        self.entries.contains_key(&path_key(path))
    }

    pub fn remove(&mut self, path: &Path) {
        self.entries.remove(&path_key(path));
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub(crate) fn prune(&mut self, now: u64, keep: usize) {
        if self.entries.len() <= keep {
            return;
        }
        let mut scored: Vec<(String, f64)> = self.entries.iter().map(|(k, e)| (k.clone(), score(e, now))).collect();
        scored.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
        scored.truncate(keep);
        let keep_keys: std::collections::HashSet<String> = scored.into_iter().map(|(k, _)| k).collect();
        self.entries.retain(|k, _| keep_keys.contains(k));
    }
}

fn path_key(path: &Path) -> String {
    crate::util::expand_clean(path)
}

fn score(entry: &FrecencyEntry, now: u64) -> f64 {
    let age = now.saturating_sub(entry.last_used) as f64;
    let half_life = 14.0 * 86_400.0;
    let recency = 0.5f64.powf(age / half_life);
    // Newer buckets get a gentle floor so a single fresh visit beats ancient noise.
    entry.count as f64 * (recency + 0.05)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recent_visits_rank_above_older_ones() {
        let now = 2_000_000_000u64;
        let mut f = Frecency::default();
        f.record(Path::new("/a/old"), now - 60 * 86_400);
        f.record(Path::new("/b/old"), now - 60 * 86_400);
        f.record(Path::new("/b/old"), now - 60 * 86_400);
        f.record(Path::new("/c/recent"), now - 60);
        let top = f.top(now, 10);
        assert_eq!(top[0].0, Path::new("/c/recent"));
        assert_eq!(top[1].0, Path::new("/b/old"));
        assert!(f.weight(Path::new("/c/recent"), now) > f.weight(Path::new("/a/old"), now));
        assert_eq!(f.weight(Path::new("/missing"), now), 0.0);
    }

    #[test]
    fn counts_accumulate_and_prune_keeps_best() {
        let now = 1_000_000u64;
        let mut f = Frecency::default();
        for i in 0..10u64 {
            for _ in 0..=i {
                f.record(&PathBuf::from(format!("/p/{i}")), now);
            }
        }
        assert_eq!(f.len(), 10);
        f.prune(now, 3);
        assert_eq!(f.len(), 3);
        assert!(f.contains(Path::new("/p/9")));
        assert!(!f.contains(Path::new("/p/0")));
        f.remove(Path::new("/p/9"));
        assert!(!f.contains(Path::new("/p/9")));
    }
}
