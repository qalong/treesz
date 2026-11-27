use rayon::prelude::*;
use std::fs;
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
    pub is_dir: bool,
    pub children: Vec<FsNode>,
    pub failed: bool,
}

impl FsNode {
    fn dir(
        path: &Path,
        modified: Option<SystemTime>,
        accessed: Option<SystemTime>,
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
            is_dir: true,
            children: Vec::new(),
            failed,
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

/// Scan `root` in parallel and return the complete tree.
///
/// Symlinks are never followed (they are counted as small files), which keeps
/// the scan both safe from cycles and fast.
pub fn scan(root: &Path, handle: &ScanHandle) -> FsNode {
    let mut node = scan_path(root, handle);
    // Give the root a descriptive label in the tree.
    node.name = root.to_string_lossy().into_owned();
    node
}

fn scan_path(path: &Path, handle: &ScanHandle) -> FsNode {
    if handle.is_cancelled() {
        return FsNode::dir(path, None, None, false);
    }

    let metadata = match fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(_) => {
            handle.scanned.fetch_add(1, Ordering::Relaxed);
            handle.errors.fetch_add(1, Ordering::Relaxed);
            let mut node = FsNode::dir(path, None, None, true);
            node.is_dir = false;
            return node;
        }
    };
    let modified = metadata.modified().ok();
    let accessed = metadata.accessed().ok();

    if !metadata.is_dir() {
        let size = metadata.len();
        handle.scanned.fetch_add(1, Ordering::Relaxed);
        handle.bytes.fetch_add(size, Ordering::Relaxed);
        return FsNode {
            name: path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| path.to_string_lossy().into_owned()),
            path: path.to_path_buf(),
            size,
            files: 1,
            dirs: 0,
            modified,
            accessed,
            is_dir: false,
            children: Vec::new(),
            failed: false,
        };
    }

    let read_dir = match fs::read_dir(path) {
        Ok(read_dir) => read_dir,
        Err(_) => {
            handle.scanned.fetch_add(1, Ordering::Relaxed);
            handle.errors.fetch_add(1, Ordering::Relaxed);
            return FsNode::dir(path, modified, accessed, true);
        }
    };

    let entries: Vec<PathBuf> = read_dir.filter_map(|entry| entry.ok().map(|e| e.path())).collect();

    let mut children: Vec<FsNode> = entries
        .par_iter()
        .filter_map(|child| {
            if handle.is_cancelled() {
                return None;
            }
            Some(scan_path(child, handle))
        })
        .collect();

    handle.scanned.fetch_add(1, Ordering::Relaxed);

    children.retain(|child| !child.failed || child.is_dir);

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

    let mut node = FsNode::dir(path, modified, accessed, false);
    node.size = size;
    node.files = files;
    node.dirs = dirs;
    node.children = children;
    node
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
