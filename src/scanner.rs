use rayon::prelude::*;
use std::fs::{self, DirEntry, Metadata};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::SystemTime;

/// Check readability without following a link supplied as the root.
pub fn validate_root(path: &Path) -> Result<(), String> {
    if path.as_os_str().is_empty() {
        return Err("请输入要扫描的目录路径。".into());
    }
    let metadata = fs::symlink_metadata(path)
        .map_err(|err| format!("无法访问目录（{err}）：{}", path.display()))?;
    if metadata.is_symlink() {
        return Err("请选择符号链接指向的实际目录。".into());
    }
    if !metadata.is_dir() {
        return Err(format!("请选择文件夹：{}", path.display()));
    }
    fs::read_dir(path)
        .map(|_| ())
        .map_err(|err| format!("无法读取该目录（{err}）：{}", path.display()))
}

/// A node in the scanned file-system tree.
#[derive(Debug, Clone)]
pub struct FsNode {
    pub name: String,
    pub path: PathBuf,
    pub size: u64,
    pub files: u64,
    pub dirs: u64,
    pub modified: Option<SystemTime>,
    pub accessed: Option<SystemTime>,
    pub created: Option<SystemTime>,
    pub is_dir: bool,
    pub children: Arc<[FsNode]>,
    pub failed: bool,
}

impl FsNode {
    pub fn aggregate(&mut self) {
        self.size = 0;
        self.files = 0;
        self.dirs = 0;
        for child in self.children.iter() {
            self.size = self.size.saturating_add(child.size);
            self.files = self.files.saturating_add(child.files);
            self.dirs = self
                .dirs
                .saturating_add(child.dirs)
                .saturating_add(u64::from(child.is_dir));
        }
    }

    pub(crate) fn dir(
        path: &Path,
        modified: Option<SystemTime>,
        accessed: Option<SystemTime>,
        created: Option<SystemTime>,
        failed: bool,
    ) -> Self {
        Self {
            name: path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| path.to_string_lossy().into_owned()),
            path: path.to_path_buf(),
            size: 0,
            files: 0,
            dirs: 0,
            modified,
            accessed,
            created,
            is_dir: true,
            children: Default::default(),
            failed,
        }
    }

    fn file(path: PathBuf, metadata: &Metadata) -> Self {
        Self {
            name: path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| path.to_string_lossy().into_owned()),
            path,
            size: metadata.len(),
            files: 1,
            dirs: 0,
            modified: metadata.modified().ok(),
            accessed: metadata.accessed().ok(),
            created: metadata.created().ok(),
            is_dir: false,
            children: Default::default(),
            failed: false,
        }
    }
}

/// Shared, thread safe scan controls and progress counters.
#[derive(Clone, Default)]
pub struct ScanHandle {
    pub rules: Arc<crate::exclusions::Rules>,
    pub allocation: Option<Arc<crate::allocation::Links>>,
    pub duplicates: Arc<AtomicU64>,
    pub cancelled: Arc<AtomicBool>,
    pub scanned: Arc<AtomicU64>,
    pub bytes: Arc<AtomicU64>,
    pub errors: Arc<AtomicU64>,
    issues: Arc<std::sync::Mutex<Vec<String>>>,
    recent_dir: Arc<std::sync::Mutex<PathBuf>>,
}

impl ScanHandle {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::Relaxed);
    }

    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Relaxed)
    }

    pub fn scanned(&self) -> u64 {
        self.scanned.load(Ordering::Relaxed)
    }

    pub fn bytes(&self) -> u64 {
        self.bytes.load(Ordering::Relaxed)
    }

    pub fn errors(&self) -> u64 {
        self.errors.load(Ordering::Relaxed)
    }

    fn record_issue(&self, path: &Path, error: std::io::Error) {
        if let Ok(mut issues) = self.issues.lock()
            && issues.len() < 1000
        {
            let kind = match error.kind() {
                std::io::ErrorKind::PermissionDenied => "权限不足",
                std::io::ErrorKind::NotFound => "路径不存在",
                _ => "读取失败",
            };
            issues.push(format!("[{kind}] {} — {}", path.display(), error));
        }
    }

    pub fn take_issues(&self) -> Vec<String> {
        self.issues
            .lock()
            .map(|mut v| std::mem::take(&mut *v))
            .unwrap_or_default()
    }

    pub fn recent_dir(&self) -> Option<PathBuf> {
        self.recent_dir.try_lock().ok().map(|p| p.clone())
    }
}

/// Counters accumulated by one rayon task per directory.
///
/// Flushing once per directory instead of once per file removes millions of
/// contended atomic read-modify-write operations on large scans.
#[derive(Default)]
struct Counters {
    scanned: u64,
    bytes: u64,
    errors: u64,
}

impl Counters {
    fn merge(&mut self, other: Counters) {
        self.scanned += other.scanned;
        self.bytes += other.bytes;
        self.errors += other.errors;
    }

    fn flush(&self, handle: &ScanHandle) {
        if self.scanned != 0 {
            handle.scanned.fetch_add(self.scanned, Ordering::Relaxed);
        }
        if self.bytes != 0 {
            handle.bytes.fetch_add(self.bytes, Ordering::Relaxed);
        }
        if self.errors != 0 {
            handle.errors.fetch_add(self.errors, Ordering::Relaxed);
        }
    }
}

/// Spawning a rayon task for every tiny directory costs more than it saves.
/// Directories with fewer entries are walked sequentially.
const PAR_THRESHOLD: usize = 32;

/// Scan `root` in parallel and return the complete tree.
///
/// Symlinks are never followed (they are counted as small files), which keeps
/// the scan both safe from cycles and fast. Directory-entry metadata returned
/// by the OS is reused instead of re-stat'ing every path, which is the main
/// reason this is much faster than a naive `symlink_metadata` per file.
pub fn scan(root: &Path, handle: &ScanHandle) -> FsNode {
    let (mut node, counters) = scan_dir(root, None, handle);
    counters.flush(handle);
    if let Some(links) = &handle.allocation
        && !handle.is_cancelled()
    {
        handle
            .duplicates
            .store(links.finish(&mut node) as u64, Ordering::Relaxed);
        handle.bytes.store(node.size, Ordering::Relaxed);
    }
    // Give the root a descriptive label in the tree.
    node.name = root.to_string_lossy().into_owned();
    node
}

/// Scan a directory. `metadata` is supplied when the caller already obtained
/// it from a `DirEntry`, avoiding a second filesystem lookup.
fn scan_dir(path: &Path, metadata: Option<Metadata>, handle: &ScanHandle) -> (FsNode, Counters) {
    let mut counters = Counters::default();
    if handle.is_cancelled() {
        return (FsNode::dir(path, None, None, None, false), counters);
    }
    if let Ok(mut recent) = handle.recent_dir.try_lock() {
        recent.clear();
        recent.push(path);
    }

    let metadata = match metadata {
        Some(meta) => meta,
        None => match fs::symlink_metadata(path) {
            Ok(meta) => meta,
            Err(error) => {
                handle.record_issue(path, error);
                counters.scanned = 1;
                counters.errors = 1;
                let mut node = FsNode::dir(path, None, None, None, true);
                node.is_dir = false;
                return (node, counters);
            }
        },
    };
    let modified = metadata.modified().ok();
    let accessed = metadata.accessed().ok();
    let created = metadata.created().ok();

    if !metadata.is_dir() {
        counters.scanned = 1;
        counters.bytes = metadata.len();
        return (FsNode::file(path.to_path_buf(), &metadata), counters);
    }

    let mut read_dir = match fs::read_dir(path) {
        Ok(read_dir) => read_dir,
        Err(error) => {
            handle.record_issue(path, error);
            counters.scanned = 1;
            counters.errors = 1;
            return (
                FsNode::dir(path, modified, accessed, created, true),
                counters,
            );
        }
    };

    counters.scanned = 1;
    let mut children = Vec::new();
    let mut entries = Vec::new();
    let mut scanned = Vec::new();
    // Only unreported counters travel up the tree. Keep scratch buffers bounded
    // even when a directory contains millions of files.
    loop {
        entries.clear();
        let mut count = 0;
        for entry in read_dir.by_ref().take(1024) {
            if handle.is_cancelled() {
                return (
                    FsNode::dir(path, modified, accessed, created, false),
                    counters,
                );
            }
            count += 1;
            match entry {
                Ok(entry) => entries.push(entry),
                Err(error) => {
                    handle.record_issue(path, error);
                    counters.errors += 1;
                }
            }
        }
        if entries.len() >= PAR_THRESHOLD {
            scanned.par_extend(
                entries
                    .par_iter()
                    .filter_map(|entry| scan_entry(entry, handle)),
            );
        } else {
            scanned.extend(entries.iter().filter_map(|entry| scan_entry(entry, handle)));
        }
        for (child, child_counters) in scanned.drain(..) {
            counters.merge(child_counters);
            if !child.failed || child.is_dir {
                children.push(child);
            }
        }
        std::mem::take(&mut counters).flush(handle);
        if handle.is_cancelled() || count < 1024 {
            break;
        }
    }

    let mut node = FsNode::dir(path, modified, accessed, created, false);
    node.children = children.into();
    node.aggregate();
    (node, counters)
}

// The Windows directory entry already contains size and timestamps. If that
// information is unavailable, use an independent no-follow metadata query.
fn entry_metadata(entry: &DirEntry, path: &Path) -> std::io::Result<Metadata> {
    entry.metadata().or_else(|_| fs::symlink_metadata(path))
}
fn scan_entry(entry: &DirEntry, handle: &ScanHandle) -> Option<(FsNode, Counters)> {
    if handle.is_cancelled() {
        return None;
    }

    let path = entry.path();
    // `file_type` comes from the directory enumeration on Windows, so it is
    // free. It also never follows symlinks — important for cycle safety.
    let is_dir = entry
        .file_type()
        .map(|kind| kind.is_dir())
        .unwrap_or_else(|_| fs::symlink_metadata(&path).is_ok_and(|meta| meta.is_dir()));
    if handle.rules.matches(&path, is_dir) {
        return None;
    }
    if is_dir {
        // `entry.metadata()` reuses the OS directory-entry buffer; no extra
        // stat call for directories either.
        let metadata = match entry_metadata(entry, &path) {
            Ok(meta) => meta,
            Err(error) => {
                handle.record_issue(&path, error);
                return Some((
                    FsNode::dir(&path, None, None, None, true),
                    Counters {
                        scanned: 1,
                        errors: 1,
                        ..Counters::default()
                    },
                ));
            }
        };
        return Some(scan_dir(&path, Some(metadata), handle));
    }

    let metadata = match entry_metadata(entry, &path) {
        Ok(meta) => meta,
        Err(error) => {
            handle.record_issue(&path, error);
            let mut node = FsNode::dir(&path, None, None, None, true);
            node.is_dir = false;
            return Some((
                node,
                Counters {
                    scanned: 1,
                    errors: 1,
                    ..Counters::default()
                },
            ));
        }
    };
    let mut file = FsNode::file(path, &metadata);
    if let Some(links) = &handle.allocation {
        match links.measure(&file.path, &metadata) {
            Ok(size) => file.size = size,
            Err(error) => {
                handle.record_issue(&file.path, error);
                file.size = 0;
                file.failed = true;
            }
        }
    }
    let size = file.size;
    let errors = u64::from(file.failed);
    Some((
        file,
        Counters {
            scanned: 1,
            bytes: size,
            errors,
        },
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scans_tree_with_aggregate_sizes() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let handle = ScanHandle::new();
        let tree = scan(&root, &handle);

        assert!(tree.is_dir);
        assert!(tree.size > 0, "source directory should have content");
        assert!(
            tree.files >= 4,
            "expected at least the four Rust source files"
        );
        assert!(!tree.children.is_empty());
        let children_size: u64 = tree.children.iter().map(|child| child.size).sum();
        assert_eq!(tree.size, children_size);
        assert!(handle.scanned() > 0);
        assert_eq!(handle.scanned(), tree.files + tree.dirs + 1);
        assert_eq!(handle.bytes(), tree.size);
        assert_eq!(handle.errors(), 0);
    }

    #[test]
    fn progress_is_visible_before_root_returns_to_caller() {
        let handle = ScanHandle::new();
        let (tree, pending) = scan_dir(
            Path::new(env!("CARGO_MANIFEST_DIR")).join("src").as_path(),
            None,
            &handle,
        );
        assert!(handle.scanned() > 0);
        pending.flush(&handle);
        assert_eq!(handle.bytes(), tree.size);
        assert_eq!(handle.scanned(), tree.files + tree.dirs + 1);
    }

    #[test]
    fn missing_root_reports_error_with_path() {
        let handle = ScanHandle::new();
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/scanner.rs/missing");
        assert!(scan(&path, &handle).failed);
        assert_eq!(handle.errors(), 1);
        assert!(handle.take_issues()[0].contains("missing"));
    }

    #[test]
    #[ignore = "requires a large directory supplied by TREESZ_TEST_DIR"]
    fn large_directory_matches_independent_enumeration() {
        let path = PathBuf::from(std::env::var_os("TREESZ_TEST_DIR").unwrap());
        let expected: Vec<_> = fs::read_dir(&path)
            .unwrap()
            .map(|item| item.unwrap().file_name())
            .collect();
        assert!(expected.len() > 2048);
        let handle = ScanHandle::new();
        let tree = scan(&path, &handle);
        let mut names: Vec<_> = tree
            .children
            .iter()
            .map(|n| n.path.file_name().unwrap().to_owned())
            .collect();
        names.sort();
        let mut expected = expected;
        expected.sort();
        assert_eq!(names, expected);
        assert_eq!(handle.errors(), 0);
        assert_eq!(handle.scanned(), tree.files + tree.dirs + 1);
        assert_eq!(handle.bytes(), tree.size);
    }

    #[test]
    fn issue_details_are_classified_and_bounded() {
        let handle = ScanHandle::new();
        for _ in 0..1001 {
            handle.record_issue(
                Path::new("受限目录"),
                std::io::ErrorKind::PermissionDenied.into(),
            );
        }
        let details = handle.take_issues();
        assert_eq!(details.len(), 1000);
        assert!(details[0].contains("[权限不足] 受限目录"));
        assert!(handle.take_issues().is_empty());
    }

    #[test]
    fn validates_scan_root_before_replacing_results() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"));
        assert!(validate_root(root).is_ok());
        assert!(validate_root(Path::new("")).is_err());
        assert!(validate_root(&root.join("Cargo.toml")).is_err());
        assert!(validate_root(&root.join("Cargo.toml/missing")).is_err());
    }

    #[test]
    fn cancel_stops_scanning_early() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let handle = ScanHandle::new();
        handle.cancel();
        let tree = scan(&root, &handle);
        assert!(tree.children.is_empty());
    }
}
