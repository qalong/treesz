//! Build a replacement snapshot off-thread. The visible snapshot stays immutable.
use crate::scanner::{self, FsNode, ScanHandle};
use std::path::{Path, PathBuf};
use std::sync::Arc;

pub fn target(root: &FsNode, selected: Option<&Path>, full: bool) -> PathBuf {
    if !full
        && let Some(path) = selected
        && let Some(node) = crate::find_node(root, path)
    {
        if node.is_dir {
            return path.to_owned();
        }
        if let Some(parent) = path.parent() {
            return parent.to_owned();
        }
    }
    root.path.clone()
}

pub fn rebuild(root: &FsNode, target: &Path, handle: &ScanHandle) -> Result<FsNode, String> {
    // Never mix independent hard-link ownership maps.
    if handle.allocation.is_some() || target == root.path {
        return rescan(&root.path, handle);
    }
    let relative = target
        .strip_prefix(&root.path)
        .map_err(|_| "目录不在当前扫描范围内")?;
    let mut path = root.path.clone();
    for part in relative.components() {
        if !matches!(part, std::path::Component::Normal(_)) {
            return Err("无效的子目录路径".into());
        }
        scanner::validate_root(&path)?;
        path.push(part);
    }
    let mut updated = rescan(target, handle)?;
    let old = crate::find_node(root, target)
        .filter(|n| n.is_dir)
        .ok_or("请重新选择目录")?;
    updated.name.clone_from(&old.name);
    let mut snapshot = root.clone();
    replace(&mut snapshot, updated, handle)?;
    Ok(snapshot)
}

fn rescan(path: &Path, handle: &ScanHandle) -> Result<FsNode, String> {
    if handle.is_cancelled() {
        return Err("已取消刷新".into());
    }
    scanner::validate_root(path)?;
    let node = scanner::scan(path, handle);
    if handle.is_cancelled() {
        Err("已取消刷新".into())
    } else if node.failed || !node.is_dir {
        Err(format!("无法刷新 {}，已保留上次结果", path.display()))
    } else {
        Ok(node)
    }
}

fn replace(parent: &mut FsNode, new: FsNode, handle: &ScanHandle) -> Result<(), String> {
    if handle.is_cancelled() {
        return Err("已取消刷新".into());
    }
    let child = Arc::make_mut(&mut parent.children)
        .iter_mut()
        .find(|child| child.is_dir && new.path.starts_with(&child.path))
        .ok_or("子目录已变化，请刷新全部")?;
    if child.path == new.path {
        *child = new;
    } else {
        replace(child, new, handle)?;
    }
    parent.aggregate();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::exclusions::Rules;
    use std::fs;

    #[test]
    fn local_refresh_matches_full_and_shares_unaffected_subtrees() {
        let root = std::env::temp_dir().join(format!(
            "treesz-refresh-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let nested = root.join("a").join("b");
        let other = root.join("other");
        let excluded = nested.join("cache");
        fs::create_dir_all(&excluded).unwrap();
        fs::create_dir(&other).unwrap();
        let data = nested.join("data");
        let temp = nested.join("temp.log");
        let cached = excluded.join("data");
        let sibling = other.join("keep");
        for path in [&data, &temp, &cached, &sibling] {
            fs::write(path, [1; 5]).unwrap();
        }
        let new_handle = || {
            let mut handle = ScanHandle::new();
            handle.rules = Arc::new(Rules::parse("cache/;*.log").unwrap());
            handle
        };
        let before = scanner::scan(&root, &new_handle());
        assert_eq!((before.size, before.files, before.dirs), (10, 2, 3));
        assert_eq!(target(&before, Some(&data), false), nested);
        assert_eq!(target(&before, Some(&nested), true), root);
        let added = nested.join("added");
        fs::create_dir(&added).unwrap();
        fs::write(&data, [1; 24]).unwrap();
        let extra = added.join("new");
        fs::write(&extra, [1; 3]).unwrap();
        let handle = new_handle();
        let partial = rebuild(&before, &nested, &handle).unwrap();
        let full = scanner::scan(&root, &new_handle());
        assert_eq!(handle.scanned(), 4);
        assert_eq!((partial.size, partial.files, partial.dirs), (32, 3, 4));
        assert_eq!(
            (partial.size, partial.files, partial.dirs),
            (full.size, full.files, full.dirs)
        );
        assert_eq!(crate::find_node(&partial, &nested).unwrap().name, "b");
        assert!(Arc::ptr_eq(
            &crate::find_node(&before, &other).unwrap().children,
            &crate::find_node(&partial, &other).unwrap().children
        ));
        assert_eq!(before.size, 10);
        handle.cancel();
        assert!(rebuild(&before, &nested, &handle).is_err());
        assert!(rebuild(&before, &nested.join("missing"), &new_handle()).is_err());
        fs::remove_file(&extra).unwrap();
        fs::remove_dir(&added).unwrap();
        let reduced = rebuild(&partial, &nested, &new_handle()).unwrap();
        assert_eq!((reduced.size, reduced.files, reduced.dirs), (29, 2, 3));
        for path in [&data, &temp, &cached, &sibling] {
            fs::remove_file(path).unwrap();
        }
        for path in [&excluded, &nested, &root.join("a"), &other, &root] {
            fs::remove_dir(path).unwrap();
        }
    }
}
