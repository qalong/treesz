//! Pure analysis helpers built on top of the scanned tree.
//!
//! Everything in this module works on `&FsNode`, so it can be tested without
//! touching the GPUI layer. The UI simply turns the returned structs into rows.

use crate::format::percent;
use crate::scanner::FsNode;
use std::cmp::Ordering;
use std::collections::{BinaryHeap, HashMap};
use std::path::PathBuf;
use std::time::{Duration, SystemTime};

/// A single file surfaced by the "top files" / "old files" panels.
#[derive(Clone, Debug)]
pub struct FileEntry {
    pub name: String,
    pub path: PathBuf,
    pub size: u64,
    pub modified: Option<SystemTime>,
    pub accessed: Option<SystemTime>,
    pub created: Option<SystemTime>,
    pub ratio: f64,
    pub tone: f32,
    /// Whole days since the effective timestamp used by the old-files filter.
    /// Zero for entries that did not come from `old_files()`.
    pub idle_days: u64,
}

impl FileEntry {
    fn new(node: &FsNode, total: u64, idle_days: u64) -> Self {
        Self {
            name: node.name.clone(),
            path: node.path.clone(),
            size: node.size,
            modified: node.modified,
            accessed: node.accessed,
            created: node.created,
            ratio: percent(node.size, total),
            tone: tone_for(node.size, total),
            idle_days,
        }
    }
}

/// Criteria for the "old large files" panel.
#[derive(Clone, Copy, Debug)]
pub struct OldFilter {
    pub min_size: u64,
    pub idle_days: u64,
    pub use_accessed: bool,
}

/// Aggregated extension statistics.
#[derive(Clone, Debug)]
pub struct ExtensionStat {
    pub ext: String,
    pub files: u64,
    pub bytes: u64,
    pub avg: u64,
    pub ratio: f64,
    pub tone: f32,
}

/// A time bucket for the age distribution panel.
#[derive(Clone, Debug)]
pub struct AgeBucket {
    pub label: &'static str,
    pub files: u64,
    pub bytes: u64,
    pub ratio: f64,
    pub tone: f32,
}

pub const AGE_LABELS: [&str; 6] = [
    "< 7 天",
    "7–30 天",
    "1–3 个月",
    "3–6 个月",
    "6–12 个月",
    "> 1 年",
];

const DAY: u64 = 86_400;
const MAX_ROWS: usize = 400;

fn tone_for(size: u64, total: u64) -> f32 {
    if size == 0 || total == 0 {
        return 0.0;
    }
    let ratio = (size as f64 / total as f64).clamp(0.0, 1.0);
    (1.0 + ratio.log10() / 5.0).clamp(0.0, 1.0) as f32
}

// Keep one iterator per directory level, including for very wide directories.
pub(crate) fn all_files(root: &FsNode) -> impl Iterator<Item = &FsNode> {
    let mut stack = vec![std::slice::from_ref(root).iter()];
    std::iter::from_fn(move || loop {
        match stack.last_mut()?.next() {
            Some(node) if node.is_dir => stack.push(node.children.iter()),
            Some(node) => return Some(node),
            None => {
                stack.pop();
            }
        }
    })
}
/// A bounded candidate for the Top-N heap. `Ord` is inverted so the largest
/// element is the *worst* candidate (smallest file, then lexically last path).
struct TopCandidate<'a> {
    idle_days: u64,
    node: &'a FsNode,
}

impl PartialEq for TopCandidate<'_> {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other) == Ordering::Equal
    }
}

impl Eq for TopCandidate<'_> {}

impl Ord for TopCandidate<'_> {
    fn cmp(&self, other: &Self) -> Ordering {
        other
            .node
            .size
            .cmp(&self.node.size)
            .then_with(|| self.node.path.cmp(&other.node.path))
    }
}

impl PartialOrd for TopCandidate<'_> {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

/// Largest files, descending by size.
///
/// Uses a bounded max-heap of size N instead of sorting every file in the
/// tree: O(files × log N) with no huge temporary vector of references.
pub fn top_files(root: &FsNode, n: usize, total: u64) -> Vec<FileEntry> {
    ranked_files(root, n, total, |_| Some(0))
}

fn ranked_files(
    root: &FsNode,
    n: usize,
    total: u64,
    idle: impl Fn(&FsNode) -> Option<u64>,
) -> Vec<FileEntry> {
    let limit = n.min(MAX_ROWS);
    if limit == 0 {
        return Vec::new();
    }
    let mut heap = BinaryHeap::with_capacity(limit);
    for node in all_files(root) {
        let Some(idle_days) = idle(node) else {
            continue;
        };
        let candidate = TopCandidate { node, idle_days };
        if heap.len() < limit {
            heap.push(candidate);
        } else if let Some(mut worst) = heap.peek_mut()
            && candidate < *worst
        {
            *worst = candidate;
        }
    }
    heap.into_sorted_vec()
        .into_iter()
        .map(|c| FileEntry::new(c.node, total, c.idle_days))
        .collect()
}
/// Files that are both large enough and untouched for long enough.
///
/// `use_accessed` picks the last-accessed time when available, falling back to
/// the modification time. Set it to `false` to always use modification time —
/// useful because NTFS may not update atime on every read.
pub fn old_files(root: &FsNode, filter: &OldFilter, total: u64, now: SystemTime) -> Vec<FileEntry> {
    let idle = Duration::from_secs(filter.idle_days.saturating_mul(DAY));
    ranked_files(root, MAX_ROWS, total, |node| {
        if node.size < filter.min_size {
            return None;
        }
        let stamp = if filter.use_accessed {
            node.accessed.or(node.modified)
        } else {
            node.modified
        }?;
        let elapsed = now.duration_since(stamp).unwrap_or_default();
        (elapsed >= idle).then_some(elapsed.as_secs() / DAY)
    })
}

pub fn access_time_coverage(root: &FsNode) -> (u64, u64) {
    all_files(root).fold((0, 0), |(covered, count), node| {
        (covered + u64::from(node.accessed.is_some()), count + 1)
    })
}
/// Aggregate by file extension, largest first.
pub fn by_extension(root: &FsNode, total: u64) -> Vec<ExtensionStat> {
    let mut map: HashMap<String, (u64, u64)> = HashMap::new();
    for node in all_files(root) {
        let ext = extension_of(&node.name);
        let entry = map.entry(ext).or_insert((0, 0));
        entry.0 += 1;
        entry.1 = entry.1.saturating_add(node.size);
    }
    let mut stats: Vec<ExtensionStat> = map
        .into_iter()
        .map(|(ext, (files, bytes))| ExtensionStat {
            avg: bytes.checked_div(files).unwrap_or(0),
            ratio: percent(bytes, total),
            tone: tone_for(bytes, total),
            ext,
            files,
            bytes,
        })
        .collect();
    stats.sort_unstable_by(|a, b| b.bytes.cmp(&a.bytes).then_with(|| a.ext.cmp(&b.ext)));
    stats.truncate(40);
    stats
}

/// Bucket files by modification age.
pub fn by_age(root: &FsNode, total: u64, now: SystemTime) -> Vec<AgeBucket> {
    let limits: [Duration; 5] = [
        Duration::from_secs(7 * DAY),
        Duration::from_secs(30 * DAY),
        Duration::from_secs(90 * DAY),
        Duration::from_secs(180 * DAY),
        Duration::from_secs(365 * DAY),
    ];
    let mut buckets: Vec<(u64, u64)> = vec![(0, 0); AGE_LABELS.len()];
    for node in all_files(root) {
        let age = node
            .modified
            .and_then(|stamp| now.duration_since(stamp).ok())
            .unwrap_or_default();
        let index = limits.iter().position(|limit| age < *limit).unwrap_or(AGE_LABELS.len() - 1);
        buckets[index].0 += 1;
        buckets[index].1 = buckets[index].1.saturating_add(node.size);
    }
    buckets
        .into_iter()
        .enumerate()
        .map(|(index, (files, bytes))| AgeBucket {
            label: AGE_LABELS[index],
            files,
            bytes,
            ratio: percent(bytes, total),
            tone: tone_for(bytes, total),
        })
        .collect()
}

fn extension_of(name: &str) -> String {
    match name.rsplit_once('.') {
        Some((_, ext)) if !ext.is_empty() && ext.len() <= 12 => ext.to_ascii_lowercase(),
        _ => "(无扩展名)".to_string(),
    }
}

/// RFC-4180 minimal escaping for CSV fields.
pub fn csv_field(value: &str) -> String {
    if value.contains(',') || value.contains('"') || value.contains('\n') || value.contains('\r') {
        format!("\"{}\"", value.replace('"', "\"\""))
    } else {
        value.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    fn file(name: &str, size: u64, modified_days_ago: u64, accessed_days_ago: Option<u64>) -> FsNode {
        let now = SystemTime::now();
        FsNode {
            name: name.to_string(),
            path: Path::new("/root").join(name),
            size,
            files: 1,
            dirs: 0,
            modified: Some(now - Duration::from_secs(modified_days_ago * DAY)),
            accessed: accessed_days_ago.map(|days| now - Duration::from_secs(days * DAY)),
            created: None,
            is_dir: false,
            children: Default::default(),
            failed: false,
        }
    }

    fn tree() -> FsNode {
        let mut root = FsNode {
            name: "root".to_string(),
            path: PathBuf::from("/root"),
            size: 0,
            files: 0,
            dirs: 0,
            modified: None,
            accessed: None,
            created: None,
            is_dir: true,
            children: Default::default(),
            failed: false,
        };
        root.children = std::sync::Arc::from([
            file("a.iso", 500, 400, Some(300)),
            file("b.txt", 200, 200, Some(10)),
            file("c.ISO", 100, 30, Some(1)),
            file("noext", 50, 3, None),
        ]);
        root.size = 850;
        root.files = 4;
        root
    }

    #[test]
    fn nested_files_resume_after_empty_directories() {
        let mut root = tree();
        let mut empty = tree();
        empty.children = Default::default();
        root.children = std::sync::Arc::from([tree(), empty, file("last.iso", 600, 400, None)]);
        assert_eq!(access_time_coverage(&root), (3, 5));
        assert_eq!(top_files(&root, 1, 1450)[0].name, "last.iso");
        assert_eq!(all_files(&root.children[2]).count(), 1);
    }

    #[test]
    fn old_files_break_ties_by_path_at_limit() {
        let mut root = tree();
        root.children = (0..MAX_ROWS + 10).rev()
            .map(|i| file(&format!("{i:04}.log"), 42, 100, None)).collect();
        let filter = OldFilter { min_size: 42, idle_days: 30, use_accessed: true };
        let rows = old_files(&root, &filter, 42 * 410, SystemTime::now());
        assert_eq!(rows.len(), MAX_ROWS);
        assert_eq!(rows[0].name, "0000.log");
        assert_eq!(rows[MAX_ROWS - 1].name, format!("{:04}.log", MAX_ROWS - 1));
    }

    #[test]
    #[ignore = "large synthetic in-memory tree"]
    fn scale_probe() {
        let count: u64 = std::env::var("TREESZ_BENCH_FILES")
            .map_or(1_000_000, |s| s.parse().unwrap());
        assert!((100_000..=5_000_000).contains(&count));
        let mut root = tree();
        root.children = (1..=count)
            .map(|i| file(&format!("item-{i:07}.log"), i, 100, None)).collect();
        root.files = count;
        root.size = count * (count + 1) / 2;
        let start = std::time::Instant::now();
        assert_eq!(access_time_coverage(&root), (0, count));
        let top = top_files(&root, 50, root.size);
        assert_eq!(top[0].size, count);
        assert_eq!(top[49].size, count - 49);
        let filter = OldFilter { min_size: 0, idle_days: 30, use_accessed: true };
        let old = old_files(&root, &filter, root.size, SystemTime::now());
        assert_eq!(old.len(), MAX_ROWS);
        assert_eq!(old[MAX_ROWS - 1].size, count - MAX_ROWS as u64 + 1);
        let stats = by_extension(&root, root.size);
        assert_eq!(stats.len(), 1);
        assert_eq!(stats[0].bytes, root.size);
        assert_eq!(stats[0].files, count);
        println!("files={count} node_bytes={} analysis={:?}", std::mem::size_of::<FsNode>(), start.elapsed());
    }

    #[test]
    fn top_files_orders_by_size_and_limits_count() {
        let tree = tree();
        let top = top_files(&tree, 2, tree.size);
        assert_eq!(top.len(), 2);
        assert_eq!(top[0].name, "a.iso");
        assert_eq!(top[1].name, "b.txt");
        assert!((top[0].ratio - 500.0 / 850.0 * 100.0).abs() < 0.01);
    }

    #[test]
    fn old_files_filters_by_size_and_idle_time() {
        let tree = tree();
        let filter = OldFilter {
            min_size: 80,
            idle_days: 180,
            use_accessed: true,
        };
        let old = old_files(&tree, &filter, tree.size, SystemTime::now());
        // a.iso: 300 idle days; b.txt atime 10 days; c.ISO 1 day; noext too small.
        assert_eq!(old.len(), 1);
        assert_eq!(old[0].name, "a.iso");
    }

    #[test]
    fn old_files_can_fall_back_to_modified_time() {
        let tree = tree();
        let filter = OldFilter {
            min_size: 80,
            idle_days: 180,
            use_accessed: false,
        };
        let old = old_files(&tree, &filter, tree.size, SystemTime::now());
        // a.iso (400d) and b.txt (200d) by mtime.
        assert_eq!(old.len(), 2);
    }

    #[test]
    fn extension_stats_merge_case_insensitively() {
        let tree = tree();
        let stats = by_extension(&tree, tree.size);
        assert_eq!(stats[0].ext, "iso");
        assert_eq!(stats[0].files, 2);
        assert_eq!(stats[0].bytes, 600);
    }

    #[test]
    fn age_buckets_cover_all_files() {
        let tree = tree();
        let buckets = by_age(&tree, tree.size, SystemTime::now());
        let files: u64 = buckets.iter().map(|bucket| bucket.files).sum();
        let bytes: u64 = buckets.iter().map(|bucket| bucket.bytes).sum();
        assert_eq!(files, 4);
        assert_eq!(bytes, 850);
        assert_eq!(buckets.len(), AGE_LABELS.len());
    }

    #[test]
    fn csv_field_escapes_commas_and_quotes() {
        assert_eq!(csv_field("plain"), "plain");
        assert_eq!(csv_field("a,b"), "\"a,b\"");
        assert_eq!(csv_field("a\"b"), "\"a\"\"b\"");
    }
}

#[cfg(test)]
mod perf_probe {
    use super::*;
    use crate::scanner::{scan, ScanHandle};
    use std::time::Instant;

    // Manual benchmark: scans a real user directory, so it is opt-in via
    // `cargo test perf_probe -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn probe() {
        let home = std::env::var_os("USERPROFILE")
            .or_else(|| std::env::var_os("HOME"))
            .expect("设置 HOME 后再运行性能探针");
        let root = std::path::PathBuf::from(home).join(".rustup");
        assert!(root.is_dir(), "性能探针目录不存在：{}", root.display());
        let h = ScanHandle::new();
        let t = Instant::now();
        let tree = scan(&root, &h);
        let scan_ms = t.elapsed().as_millis();
        let total = tree.size;
        let files = tree.files;
        println!("SCAN: {scan_ms}ms  files={files}  dirs={}  size={total}", tree.dirs);

        let t = Instant::now();
        let tf = top_files(&tree, 50, total);
        println!("TOP50: {:?} (n={})", t.elapsed(), tf.len());

        let t = Instant::now();
        let be = by_extension(&tree, total);
        println!("BY_EXT: {:?} (n={})", t.elapsed(), be.len());

        let t = Instant::now();
        let ba = by_age(&tree, total, SystemTime::now());
        println!("BY_AGE: {:?} (n={})", t.elapsed(), ba.len());

        let t = Instant::now();
        let cov = access_time_coverage(&tree);
        println!("ATIME_COV: {:?} {cov:?}", t.elapsed());

        let f = OldFilter { min_size: 10*1024*1024, idle_days: 90, use_accessed: true };
        let t = Instant::now();
        let of = old_files(&tree, &f, total, SystemTime::now());
        println!("OLD: {:?} (n={})", t.elapsed(), of.len());
    }
}
