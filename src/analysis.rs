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

fn collect_files<'a>(node: &'a FsNode, out: &mut Vec<&'a FsNode>) {
    if !node.is_dir {
        out.push(node);
    }
    for child in &node.children {
        collect_files(child, out);
    }
}

fn all_files(root: &FsNode) -> Vec<&FsNode> {
    let mut files = Vec::new();
    collect_files(root, &mut files);
    files
}

/// A bounded candidate for the Top-N heap. `Ord` is inverted so the largest
/// element is the *worst* candidate (smallest file, then lexically last path).
struct TopCandidate<'a> {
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
    let limit = n.min(MAX_ROWS);
    if limit == 0 {
        return Vec::new();
    }
    let mut heap: BinaryHeap<TopCandidate<'_>> = BinaryHeap::with_capacity(limit);
    let mut stack = vec![root];
    while let Some(node) = stack.pop() {
        if !node.is_dir {
            let candidate = TopCandidate { node };
            if heap.len() < limit {
                heap.push(candidate);
            } else if let Some(worst) = heap.peek()
                && candidate < *worst
            {
                heap.pop();
                heap.push(candidate);
            }
        }
        stack.extend(node.children.iter());
    }

    let mut files: Vec<&FsNode> = heap.into_iter().map(|candidate| candidate.node).collect();
    files.sort_unstable_by(|a, b| b.size.cmp(&a.size).then_with(|| a.path.cmp(&b.path)));
    files
        .into_iter()
        .map(|node| FileEntry::new(node, total, 0))
        .collect()
}

/// Files that are both large enough and untouched for long enough.
///
/// `use_accessed` picks the last-accessed time when available, falling back to
/// the modification time. Set it to `false` to always use modification time —
/// useful because NTFS may not update atime on every read.
pub fn old_files(root: &FsNode, filter: &OldFilter, total: u64, now: SystemTime) -> Vec<FileEntry> {
    let idle = Duration::from_secs(filter.idle_days.saturating_mul(DAY));
    // Keep the elapsed time alongside each node so callers do not have to walk
    // the tree again just to render the "idle days" column.
    let mut files: Vec<(&FsNode, u64)> = all_files(root)
        .into_iter()
        .filter_map(|node| {
            if node.size < filter.min_size {
                return None;
            }
            let stamp = if filter.use_accessed {
                node.accessed.or(node.modified)
            } else {
                node.modified
            };
            let stamp = stamp?;
            // A future timestamp means "touched just now", never old.
            let elapsed = now.duration_since(stamp).unwrap_or_default();
            if elapsed >= idle {
                Some((node, elapsed.as_secs() / DAY))
            } else {
                None
            }
        })
        .collect();
    files.sort_unstable_by_key(|(node, _)| std::cmp::Reverse(node.size));
    files
        .into_iter()
        .take(MAX_ROWS)
        .map(|(node, idle_days)| FileEntry::new(node, total, idle_days))
        .collect()
}

/// (files with atime, total files) — used to warn when atime is unreliable.
pub fn access_time_coverage(root: &FsNode) -> (u64, u64) {
    let files = all_files(root);
    let with_atime = files.iter().filter(|node| node.accessed.is_some()).count() as u64;
    (with_atime, files.len() as u64)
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
            children: Vec::new(),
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
            children: Vec::new(),
            failed: false,
        };
        root.children = vec![
            file("a.iso", 500, 400, Some(300)),
            file("b.txt", 200, 200, Some(10)),
            file("c.ISO", 100, 30, Some(1)),
            file("noext", 50, 3, None),
        ];
        root.size = 850;
        root.files = 4;
        root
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
