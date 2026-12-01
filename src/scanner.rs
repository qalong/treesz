use rayon::prelude::*;
use std::fs::{self, DirEntry, Metadata};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::SystemTime;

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
    pub children: Vec<FsNode>,
    pub failed: bool,
}

impl FsNode {
    fn dir(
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
            children: Vec::new(),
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
            children: Vec::new(),
            failed: false,
        }
    }
}

/// Shared, thread safe scan controls and progress counters.
#[derive(Clone, Default)]
pub struct ScanHandle {
    pub cancelled: Arc<AtomicBool>,
    pub scanned: Arc<AtomicU64>,
    pub bytes: Arc<AtomicU64>,
    pub errors: Arc<AtomicU64>,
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

    let metadata = match metadata {
        Some(meta) => meta,
        None => match fs::symlink_metadata(path) {
            Ok(meta) => meta,
            Err(_) => {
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

    let read_dir = match fs::read_dir(path) {
        Ok(read_dir) => read_dir,
        Err(_) => {
            counters.scanned = 1;
            counters.errors = 1;
            return (
                FsNode::dir(path, modified, accessed, created, true),
                counters,
            );
        }
    };

    counters.scanned = 1;
    let mut entries: Vec<DirEntry> = Vec::new();
    for entry in read_dir {
        match entry {
            Ok(entry) => entries.push(entry),
            Err(_) => counters.errors += 1,
        }
    }

    let scanned: Vec<(FsNode, Counters)> = if entries.len() >= PAR_THRESHOLD {
        entries
            .par_iter()
            .filter_map(|entry| scan_entry(entry, handle))
            .collect()
    } else {
        entries
            .iter()
            .filter_map(|entry| scan_entry(entry, handle))
            .collect()
    };

    let mut children = Vec::with_capacity(scanned.len());
    for (child, child_counters) in scanned {
        counters.merge(child_counters);
        if !child.failed || child.is_dir {
            children.push(child);
        }
    }

    let mut size = 0u64;
    let mut files = 0u64;
    let mut dirs = 0u64;
    for child in &children {
        size = size.saturating_add(child.size);
        files = files.saturating_add(child.files);
        dirs = dirs.saturating_add(child.dirs);
        if child.is_dir {
            dirs += 1;
        }
    }

    let mut node = FsNode::dir(path, modified, accessed, created, false);
    node.size = size;
    node.files = files;
    node.dirs = dirs;
    node.children = children;
    (node, counters)
}

fn scan_entry(entry: &DirEntry, handle: &ScanHandle) -> Option<(FsNode, Counters)> {
    if handle.is_cancelled() {
        return None;
    }

    let path = entry.path();
    // `file_type` comes from the directory enumeration on Windows, so it is
    // free. It also never follows symlinks — important for cycle safety.
    let is_dir = entry.file_type().is_ok_and(|kind| kind.is_dir());
    if is_dir {
        // `entry.metadata()` reuses the OS directory-entry buffer; no extra
        // stat call for directories either.
        let metadata = match entry.metadata() {
            Ok(meta) => meta,
            Err(_) => {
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

    let metadata = match entry.metadata() {
        Ok(meta) => meta,
        Err(_) => {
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
    let size = metadata.len();
    Some((
        FsNode::file(path, &metadata),
        Counters {
            scanned: 1,
            bytes: size,
            errors: 0,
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
        assert!(tree.files >= 4, "expected at least the four Rust source files");
        assert!(!tree.children.is_empty());
        let children_size: u64 = tree.children.iter().map(|child| child.size).sum();
        assert_eq!(tree.size, children_size);
        assert!(handle.scanned() > 0);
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
