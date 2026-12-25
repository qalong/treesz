//! Recycle a single, explicitly confirmed entry. Never fall back to unlinking it.
use crate::scanner::FsNode;
use std::{
    fs,
    path::{Component, Path, PathBuf},
    time::SystemTime,
};

pub struct Request {
    pub path: PathBuf,
    pub is_dir: bool,
    pub size: u64,
    pub files: u64,
    root: PathBuf,
    modified: Option<SystemTime>,
    created: Option<SystemTime>,
    allocated: bool,
}

pub fn eligible(root: &Path, path: &Path) -> bool {
    #[cfg(windows)]
    {
        use std::path::Prefix;
        if !matches!(path.components().next(), Some(Component::Prefix(p)) if matches!(p.kind(), Prefix::Disk(_)))
        {
            return false;
        }
        for part in path.components() {
            if let Component::Normal(name) = part {
                let Some(name) = name.to_str() else {
                    return false;
                };
                if name.ends_with([' ', '.'])
                    || name.contains(':')
                    || name.eq_ignore_ascii_case("$Recycle.Bin")
                {
                    return false;
                }
            }
        }
    }
    root.is_absolute()
        && path != root
        && path.starts_with(root)
        && path.file_name().is_some()
        && !path
            .components()
            .any(|part| matches!(part, Component::ParentDir))
}

impl Request {
    pub fn new(root: &FsNode, path: &Path, allocated: bool) -> Option<Self> {
        if !eligible(&root.path, path) {
            return None;
        }
        let n = crate::find_node(root, path)?;
        if n.failed || n.path != path {
            return None;
        }
        Some(Self {
            root: root.path.clone(),
            path: n.path.clone(),
            is_dir: n.is_dir,
            size: n.size,
            files: n.files,
            modified: n.modified,
            created: n.created,
            allocated,
        })
    }

    fn validate(&self) -> Result<(), String> {
        if !eligible(&self.root, &self.path) {
            return Err("无法移除扫描根目录或扫描范围外的项目".into());
        }
        #[cfg(windows)]
        {
            use windows_sys::Win32::Storage::FileSystem::GetDriveTypeW;
            let drive = self.path.as_os_str().to_string_lossy().as_bytes()[0];
            let root = [drive as u16, 58, 92, 0];
            // Only DRIVE_FIXED. Mapped network drives must never be sent to the shell.
            if unsafe { GetDriveTypeW(root.as_ptr()) } != 3 {
                return Err("仅支持将本地固定磁盘上的项目移至回收站".into());
            }
        }
        // Check ancestors from the filesystem root down before inspecting the leaf.
        let mut current = PathBuf::new();
        for part in self.path.components() {
            current.push(part);
            if !matches!(part, Component::Normal(_)) {
                continue;
            }
            let meta = fs::symlink_metadata(&current)
                .map_err(|e| format!("无法检查 {}，请刷新后重试。{e}", current.display()))?;
            #[cfg(windows)]
            let linked = {
                use std::os::windows::fs::MetadataExt;
                meta.file_attributes()
                    & windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT
                    != 0
            };
            #[cfg(not(windows))]
            let linked = meta.is_symlink();
            if linked {
                return Err("路径包含链接或重解析点，已取消操作".into());
            }
            if current == self.path {
                if self.is_dir != meta.is_dir()
                    || !(meta.is_file() || meta.is_dir())
                    || self.created != meta.created().ok()
                    || self.modified != meta.modified().ok()
                    || (!self.allocated && !self.is_dir && self.size != meta.len())
                {
                    return Err("项目已发生变化，请先刷新所在目录再试".into());
                }
            } else if !meta.is_dir() {
                return Err("上级目录已发生变化，请先刷新".into());
            }
        }
        Ok(())
    }

    pub fn execute(self) -> Result<PathBuf, String> {
        let parent = self.path.parent().ok_or("无法处理磁盘根目录")?.to_owned();
        self.validate()?;
        send_to_trash(&self.path)?;
        match fs::symlink_metadata(&self.path) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(parent),
            _ => Err("无法确认项目已移至回收站，请刷新所在目录核对".into()),
        }
    }
}

#[cfg(windows)]
fn send_to_trash(path: &Path) -> Result<(), String> {
    use windows::{
        Win32::{
            System::Com::{
                CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
                CoUninitialize,
            },
            UI::Shell::{
                FOF_NO_UI, FOF_NORECURSEREPARSE, FOFX_EARLYFAILURE, FOFX_RECYCLEONDELETE,
                FileOperation, IFileOperation, IShellItem, SHCreateItemFromParsingName,
            },
        },
        core::{HSTRING, Result as WinResult},
    };
    // GPUI's worker can already be MTA. Shell file operations require their own STA.
    let name = HSTRING::from(path.as_os_str());
    let result = std::thread::Builder::new()
        .name("treesz-recycle".into())
        .spawn(move || -> WinResult<bool> {
            struct Apartment;
            impl Drop for Apartment {
                fn drop(&mut self) {
                    unsafe { CoUninitialize() }
                }
            }
            // The interfaces are released on this thread before Apartment drops.
            unsafe {
                CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()?;
                let _apartment = Apartment;
                let item: IShellItem = SHCreateItemFromParsingName(&name, None)?;
                let op: IFileOperation =
                    CoCreateInstance(&FileOperation, None, CLSCTX_INPROC_SERVER)?;
                op.SetOperationFlags(
                    FOFX_RECYCLEONDELETE | FOFX_EARLYFAILURE | FOF_NO_UI | FOF_NORECURSEREPARSE,
                )?;
                op.DeleteItem(&item, None)?;
                op.PerformOperations()?;
                Ok(!op.GetAnyOperationsAborted()?.as_bool())
            }
        })
        .map_err(|e| e.to_string())?
        .join()
        .map_err(|_| "回收站操作中断")?;
    match result {
        Ok(true) => Ok(()),
        Ok(false) => Err("系统取消了操作，请检查回收站设置、文件占用和访问权限".into()),
        Err(e) => Err(format!("系统无法将项目移至回收站。{e}")),
    }
}

#[cfg(not(windows))]
fn send_to_trash(path: &Path) -> Result<(), String> {
    use std::process::Command;
    #[cfg(target_os="macos")]
    let result = Command::new("/usr/bin/osascript")
        .args(["-l","JavaScript","-e",r#"function run(argv) {
            ObjC.import('Foundation')
            const url = $.NSURL.fileURLWithPath(argv[0])
            if (!$.NSFileManager.defaultManager.trashItemAtURLResultingItemURLError(url, null, null))
                throw new Error('Trash unavailable')
        }"#]).arg(path).output();
    #[cfg(not(target_os = "macos"))]
    let result = Command::new("gio").args(["trash", "--"]).arg(path).output();
    let output = result.map_err(|e| format!("无法调用系统回收站。{e}"))?;
    if output.status.success() {
        Ok(())
    } else {
        Err(format!(
            "系统回收站操作失败。{}",
            String::from_utf8_lossy(&output.stderr)
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scanner::{ScanHandle, scan};

    #[test]
    fn only_strict_descendants_without_parent_segments_are_eligible() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"));
        assert!(eligible(root, &root.join("folder/file")));
        assert!(!eligible(root, root));
        assert!(!eligible(root, &root.join("folder/../file")));
        assert!(!eligible(Path::new("relative"), Path::new("relative/file")));
    }

    #[test]
    fn target_must_be_a_scanned_descendant() {
        let temp = tempfile::tempdir().unwrap();
        let base = temp.path().join("sample");
        fs::create_dir(&base).unwrap();
        let child = base.join("copy.txt");
        fs::write(&child, b"abc").unwrap();
        let tree = scan(&base, &ScanHandle::new());
        assert!(Request::new(&tree, &child, false).is_some());
        for invalid in [
            base.clone(),
            base.join("../other"),
            temp.path().join("sample2"),
            base.join("missing"),
        ] {
            assert!(Request::new(&tree, &invalid, false).is_none());
        }
    }

    #[test]
    fn changed_file_is_not_recycled() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("original.txt");
        fs::write(&path, b"first").unwrap();
        let tree = scan(temp.path(), &ScanHandle::new());
        let request = Request::new(&tree, &path, false).unwrap();
        fs::write(&path, b"replacement").unwrap();
        assert!(request.validate().is_err());
        assert_eq!(fs::read(path).unwrap(), b"replacement");
    }

    #[test]
    fn stale_directory_and_missing_file_are_rejected() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path().join("nested");
        fs::create_dir(&dir).unwrap();
        let file = dir.join("sample.txt");
        fs::write(&file, b"abc").unwrap();
        let tree = scan(temp.path(), &ScanHandle::new());
        let folder = Request::new(&tree, &dir, false).unwrap();
        let entry = Request::new(&tree, &file, false).unwrap();
        fs::rename(&dir, temp.path().join("renamed")).unwrap();
        fs::write(&dir, b"file").unwrap();
        assert!(folder.validate().is_err());
        assert!(entry.validate().is_err());
    }

    #[test]
    #[cfg(windows)]
    #[ignore = "moves only freshly generated samples into the Windows recycle bin"]
    fn recycle_then_refresh_keeps_siblings() {
        use crate::refresh;
        let temp = tempfile::Builder::new()
            .prefix("treesz-recycle-")
            .tempdir()
            .unwrap();
        let root = temp.path();
        let folder = root.join("临时样本");
        let keep = root.join("keep.txt");
        let file = folder.join("remove-me.txt");
        fs::create_dir(&folder).unwrap();
        fs::write(&file, b"abc").unwrap();
        fs::write(folder.join("inside.txt"), b"nested").unwrap();
        fs::write(&keep, b"keep").unwrap();
        let handle = ScanHandle::new();
        let tree = scan(root, &handle);
        let request = Request::new(&tree, &file, false).unwrap();
        let parent = request.execute().expect("recycle sample file");
        assert_eq!(parent, folder);
        let updated = refresh::rebuild(&tree, &parent, &handle).unwrap();
        assert_eq!((updated.files, updated.dirs, updated.size), (2, 1, 10));
        assert!(!file.exists());
        let request = Request::new(&updated, &folder, false).unwrap();
        let parent = request.execute().expect("recycle sample directory");
        assert_eq!(parent, root);
        let final_tree = refresh::rebuild(&updated, &parent, &handle).unwrap();
        assert_eq!(
            (final_tree.files, final_tree.dirs, final_tree.size),
            (1, 0, 4)
        );
        assert!(!folder.exists());
        assert_eq!(fs::read(keep).unwrap(), b"keep");
    }

    #[cfg(windows)]
    #[test]
    fn refuse_network_and_shell_path_aliases() {
        let root = Path::new(r"C:\");
        for path in [
            r"C:\$Recycle.Bin\entry",
            r"C:\ads:stream",
            r"C:\data\entry.",
            r"C:\trailing ",
            r"C:\folder\..\other",
        ] {
            assert!(!eligible(root, Path::new(path)));
        }
        assert!(!eligible(
            Path::new(r"\\host\share"),
            Path::new(r"\\host\share\file")
        ));
    }
}
