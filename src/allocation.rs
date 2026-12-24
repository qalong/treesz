//! File allocation only. Shared extents and directory metadata are not attributed.
use crate::scanner::FsNode;
use std::collections::{HashMap, HashSet};
use std::fs::Metadata;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

type Identity = (u64, u128);

#[derive(Default)]
pub struct Links {
    owners: Mutex<HashMap<Identity, PathBuf>>,
    duplicates: Mutex<HashSet<PathBuf>>,
}

impl Links {
    pub fn measure(&self, path: &Path, metadata: &Metadata) -> io::Result<u64> {
        if !metadata.is_file() {
            return Ok(0);
        }
        let (size, id, _) = allocation(path, metadata)?;
        if let Some(id) = id {
            self.record(path, id);
        }
        Ok(size)
    }

    fn record(&self, path: &Path, id: Identity) {
        let mut owners = self.owners.lock().unwrap();
        // Parallel enumeration order varies. Charge the lexically first path.
        let owner = owners.entry(id).or_insert_with(|| path.to_owned());
        if owner != path {
            let mut other = path.to_owned();
            if other < *owner {
                std::mem::swap(owner, &mut other);
            }
            self.duplicates.lock().unwrap().insert(other);
        }
    }

    pub fn finish(&self, root: &mut FsNode) -> usize {
        fn adjust(node: &mut FsNode, duplicates: &HashSet<PathBuf>) {
            if node.is_dir {
                node.size = 0;
                for child in std::sync::Arc::make_mut(&mut node.children) {
                    adjust(child, duplicates);
                    node.size = node.size.saturating_add(child.size);
                }
            } else if duplicates.contains(&node.path) {
                node.size = 0;
            }
        }
        let duplicates = self.duplicates.lock().unwrap();
        if !duplicates.is_empty() {
            adjust(root, &duplicates);
        }
        duplicates.len()
    }
}

#[cfg(unix)]
fn allocation(_: &Path, meta: &Metadata) -> io::Result<(u64, Option<Identity>, u64)> {
    use std::os::unix::fs::MetadataExt;
    Ok((
        meta.blocks().saturating_mul(512),
        (meta.nlink() > 1).then(|| (meta.dev(), u128::from(meta.ino()))),
        meta.nlink(),
    ))
}

#[cfg(windows)]
fn allocation(path: &Path, meta: &Metadata) -> io::Result<(u64, Option<Identity>, u64)> {
    use std::os::windows::{
        fs::{MetadataExt, OpenOptionsExt},
        io::AsRawHandle,
    };
    use windows_sys::Win32::Storage::FileSystem::*;
    let file = std::fs::OpenOptions::new()
        .access_mode(FILE_READ_ATTRIBUTES)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)?;
    macro_rules! query {
        ($class:ident, $ty:ty) => {{
            let mut info = <$ty>::default();
            // SAFETY: each class below uses its matching Win32 buffer and a live file.
            if unsafe {
                GetFileInformationByHandleEx(
                    file.as_raw_handle(),
                    $class,
                    std::ptr::from_mut(&mut info).cast(),
                    size_of::<$ty>() as u32,
                )
            } == 0
            {
                return Err(io::Error::last_os_error());
            }
            info
        }};
    }
    let standard = query!(FileStandardInfo, FILE_STANDARD_INFO);
    let bytes =
        if meta.file_attributes() & (FILE_ATTRIBUTE_COMPRESSED | FILE_ATTRIBUTE_SPARSE_FILE) != 0 {
            query!(FileCompressionInfo, FILE_COMPRESSION_INFO).CompressedFileSize
        } else {
            standard.AllocationSize
        };
    let id = if standard.NumberOfLinks > 1 {
        let info = query!(FileIdInfo, FILE_ID_INFO);
        Some((
            info.VolumeSerialNumber,
            u128::from_le_bytes(info.FileId.Identifier),
        ))
    } else {
        None
    };
    Ok((bytes.max(0) as u64, id, u64::from(standard.NumberOfLinks)))
}

pub(crate) fn link_id(path: &Path, meta: &Metadata) -> io::Result<Option<(u64, u128)>> {
    allocation(path, meta).map(|(_, id, _)| id)
}

pub fn file_details(path: &Path, meta: &Metadata) -> io::Result<(u64, u64)> {
    allocation(path, meta).map(|(bytes, _, links)| (bytes, links))
}

#[cfg(test)]
mod tests {
    use super::Links;
    use crate::scanner::{ScanHandle, scan};
    use std::path::{Path, PathBuf};

    #[test]
    fn real_allocation_scan() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut handle = ScanHandle::new();
        handle.allocation = Some(Default::default());
        let root = scan(&path, &handle);
        assert_eq!(handle.errors(), 0);
        assert_eq!(root.size, handle.bytes());
        assert!(root.size > 0);
        assert_eq!(root.size, root.children.iter().map(|n| n.size).sum::<u64>());
    }

    #[test]
    fn link_order_and_volume_are_independent() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        for reverse in [false, true] {
            let mut root = scan(&dir, &ScanHandle::new());
            let links = Links::default();
            let first = dir.join("analysis.rs");
            let last = dir.join("scanner.rs");
            let before = root.size;
            let removed = root.children.iter().find(|n| n.path == last).unwrap().size;
            for path in if reverse {
                [&last, &first]
            } else {
                [&first, &last]
            } {
                links.record(path, (1, 7));
            }
            links.record(&dir.join("main.rs"), (2, 7));
            assert_eq!(links.finish(&mut root), 1);
            assert_eq!(root.size, before - removed);
            assert_eq!(
                root.children.iter().find(|n| n.path == last).unwrap().size,
                0
            );
        }
    }

    #[test]
    #[ignore = "supply two existing hard links"]
    fn real_link_pair() {
        let paths = ["TREESZ_LINK_A", "TREESZ_LINK_B"]
            .map(|key| PathBuf::from(std::env::var_os(key).unwrap()));
        assert_ne!(paths[0], paths[1]);
        let links = Links::default();
        let mut root = scan(
            Path::new(env!("CARGO_MANIFEST_DIR")).join("src").as_path(),
            &ScanHandle::new(),
        );
        root.children = paths
            .iter()
            .map(|path| {
                let mut node = scan(path, &ScanHandle::new());
                node.size = links
                    .measure(path, &std::fs::symlink_metadata(path).unwrap())
                    .unwrap();
                node
            })
            .collect();
        let expected = root.children[0].size;
        let mut logical = root.clone();
        logical.children = paths.iter().map(|p| scan(p, &ScanHandle::new())).collect();
        assert!(
            crate::insights::duplicates(&logical, &std::sync::atomic::AtomicBool::new(false))
                .unwrap()
                .rows
                .is_empty()
        );
        assert!(expected > 0);
        assert_eq!(root.children[1].size, expected);
        assert_eq!(links.finish(&mut root), 1);
        assert_eq!(root.size, expected);
    }
}
