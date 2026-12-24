use crate::format::{human_count, human_size};
use std::path::Path;

pub type Details = Vec<(&'static str, String)>;

fn bytes(n: u64) -> String {
    format!("{}（{} 字节）", human_size(n), human_count(n))
}

#[cfg(windows)]
fn acl_summary(path: &Path) -> std::io::Result<String> {
    use std::{
        io,
        os::windows::{fs::OpenOptionsExt, io::AsRawHandle},
        ptr::null_mut,
    };
    use windows_sys::Win32::{
        Security::*,
        Storage::FileSystem::*,
        System::SystemServices::{ACCESS_ALLOWED_ACE_TYPE, ACCESS_DENIED_ACE_TYPE},
    };
    let file = std::fs::OpenOptions::new()
        .access_mode(READ_CONTROL)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)?;
    let mut size = 0;
    // SAFETY: the sizing call takes a null buffer. The file remains open until all reads finish.
    unsafe {
        GetKernelObjectSecurity(
            file.as_raw_handle(),
            DACL_SECURITY_INFORMATION,
            null_mut(),
            0,
            &mut size,
        )
    };
    if size == 0 {
        return Err(io::Error::last_os_error());
    }
    let mut buffer = vec![0usize; (size as usize).div_ceil(size_of::<usize>())];
    let descriptor = buffer.as_mut_ptr().cast();
    let mut acl = null_mut();
    let (mut present, mut defaulted) = (0, 0);
    let (mut allow, mut deny, mut inherited) = (0, 0, 0);
    // SAFETY: descriptor is aligned and holds at least size bytes. The ACL and
    // ACE pointers are only used on success, while the descriptor stays alive.
    unsafe {
        if GetKernelObjectSecurity(
            file.as_raw_handle(),
            DACL_SECURITY_INFORMATION,
            descriptor,
            size,
            &mut size,
        ) == 0
            || GetSecurityDescriptorDacl(descriptor, &mut present, &mut acl, &mut defaulted) == 0
        {
            return Err(io::Error::last_os_error());
        }
        if present == 0 || acl.is_null() {
            return Ok("未设置 DACL".into());
        }
        let count = (*acl).AceCount as u32;
        for i in 0..count {
            let mut ace = null_mut();
            if GetAce(acl, i, &mut ace) == 0 {
                return Err(io::Error::last_os_error());
            }
            let header = &*ace.cast::<ACE_HEADER>();
            match header.AceType as u32 {
                ACCESS_ALLOWED_ACE_TYPE => allow += 1,
                ACCESS_DENIED_ACE_TYPE => deny += 1,
                _ => {}
            }
            if header.AceFlags as u32 & INHERITED_ACE != 0 {
                inherited += 1
            }
        }
        Ok(format!(
            "共 {count} 条 · 普通允许 {allow} · 普通拒绝 {deny} · 继承 {inherited}"
        ))
    }
}
pub fn inspect(path: &Path) -> Details {
    let meta = match std::fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(error) => return vec![("当前状态", error.to_string())],
    };
    let mut attributes = Vec::new();
    let mut rows = vec![];
    if meta.is_symlink() {
        attributes.push("符号链接");
    }
    if meta.permissions().readonly() {
        attributes.push("只读");
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        use windows_sys::Win32::Storage::FileSystem::*;
        rows.push((
            "权限 ACL",
            acl_summary(path).unwrap_or_else(|e| format!("无法读取 {e}")),
        ));
        for (mask, label) in [
            (FILE_ATTRIBUTE_HIDDEN, "隐藏"),
            (FILE_ATTRIBUTE_SYSTEM, "系统"),
            (FILE_ATTRIBUTE_ARCHIVE, "存档"),
            (FILE_ATTRIBUTE_COMPRESSED, "压缩"),
            (FILE_ATTRIBUTE_SPARSE_FILE, "稀疏文件"),
            (FILE_ATTRIBUTE_ENCRYPTED, "已加密"),
            (FILE_ATTRIBUTE_OFFLINE, "脱机"),
            (FILE_ATTRIBUTE_REPARSE_POINT, "重解析点"),
        ] {
            if meta.file_attributes() & mask != 0 {
                attributes.push(label);
            }
        }
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if path
            .file_name()
            .is_some_and(|n| n.as_encoded_bytes().starts_with(b"."))
        {
            attributes.push("隐藏");
        }
        rows.push((
            "权限",
            format!("{:04o}", meta.permissions().mode() & 0o7777),
        ));
    }
    rows.push((
        "文件属性",
        if attributes.is_empty() {
            "普通".into()
        } else {
            attributes.join(" · ")
        },
    ));
    if meta.is_file() {
        rows.push(("逻辑大小", bytes(meta.len())));
        match crate::allocation::file_details(path, &meta) {
            Ok((size, links)) => {
                rows.push(("磁盘占用", bytes(size)));
                rows.push(("硬链接数", human_count(links)));
            }
            Err(error) => rows.push(("占用查询", error.to_string())),
        }
    }
    rows
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_directory_and_missing_paths() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"));
        let file = root.join("Cargo.toml");
        let rows = inspect(&file);
        #[cfg(windows)]
        assert!(acl_summary(&file).is_ok());
        assert!(rows.contains(&("逻辑大小", bytes(std::fs::metadata(&file).unwrap().len()))));
        assert!(rows.iter().any(|(key, _)| *key == "硬链接数"));
        assert!(!inspect(root).iter().any(|(key, _)| *key == "逻辑大小"));
        assert_eq!(inspect(&file.join("missing"))[0].0, "当前状态");
    }

    #[test]
    fn long_unicode_path_supports_scan_properties_and_refresh() {
        use crate::scanner::{ScanHandle, scan, validate_root};
        let root = std::env::temp_dir().join(format!(
            "treesz-long-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let mut dir = root.clone();
        while dir.as_os_str().to_string_lossy().encode_utf16().count() < 300 {
            dir.push("测试目录-abcdefghijklmnop");
        }
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("中文文件.txt");
        std::fs::write(&file, b"tree").unwrap();
        validate_root(&dir).unwrap();
        let tree = scan(&root, &ScanHandle::new());
        assert_eq!(crate::find_node(&tree, &file).unwrap().size, 4);
        assert!(inspect(&file).iter().any(|(key, _)| *key == "磁盘占用"));
        std::fs::write(&file, b"treesz").unwrap();
        let updated = crate::refresh::rebuild(&tree, &dir, &ScanHandle::new()).unwrap();
        assert_eq!(updated.size, 6);
        std::fs::remove_file(file).unwrap();
        for path in dir.ancestors().take_while(|p| p.starts_with(&root)) {
            std::fs::remove_dir(path).unwrap();
        }
    }
}
