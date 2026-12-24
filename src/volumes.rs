use std::path::PathBuf;

pub struct Volume {
    pub path: PathBuf,
    pub total: u64,
    pub used: u64,
    pub available: u64,
}

#[cfg(windows)]
pub fn list() -> Result<Vec<Volume>, String> {
    use windows_sys::Win32::Storage::FileSystem::{
        GetDiskFreeSpaceExW, GetDriveTypeW, GetLogicalDrives,
    };
    // SAFETY: returns a drive-letter bit mask and takes no pointers.
    let mask = unsafe { GetLogicalDrives() };
    if mask == 0 {
        return Err(std::io::Error::last_os_error().to_string());
    }
    let mut disks = vec![];
    for letter in b'A'..=b'Z' {
        if mask & (1 << (letter - b'A')) == 0 {
            continue;
        }
        let path = format!("{}:\\", char::from(letter));
        let wide = [letter as u16, b':' as u16, b'\\' as u16, 0];
        // SAFETY: wide is a NUL-terminated root. Avoid network and optical drives.
        if !matches!(unsafe { GetDriveTypeW(wide.as_ptr()) }, 2 | 3) {
            continue;
        }
        let (mut total, mut available) = (0, 0);
        // Use the caller's quota for both values. All output pointers live through this call.
        let ok = unsafe {
            GetDiskFreeSpaceExW(
                wide.as_ptr(),
                &mut available,
                &mut total,
                std::ptr::null_mut(),
            )
        };
        if ok != 0 && total != 0 {
            disks.push(Volume {
                path: path.into(),
                total,
                used: total.saturating_sub(available),
                available,
            });
        }
    }
    Ok(disks)
}

#[cfg(unix)]
pub fn list() -> Result<Vec<Volume>, String> {
    let result = std::process::Command::new("/bin/df")
        .args(["-k", "-P", "-l"])
        .env("LC_ALL", "C")
        .output()
        .map_err(|e| e.to_string())?;
    let volumes = parse_df(&String::from_utf8_lossy(&result.stdout));
    if !result.status.success() && volumes.is_empty() {
        return Err(String::from_utf8_lossy(&result.stderr).trim().to_string());
    }
    Ok(volumes)
}

#[cfg(any(unix, test))]
fn parse_df(text: &str) -> Vec<Volume> {
    text.lines()
        .filter_map(|line| {
            let (left, path) = line.split_once('%')?;
            let path = path.trim_start();
            if !(path == "/"
                || (line.starts_with("/dev/")
                    && path.starts_with('/')
                    && !path.starts_with("/System/Volumes/")))
            {
                return None;
            }
            let mut cols = left.split_whitespace().rev();
            cols.next()?.parse::<u32>().ok()?;
            let mut bytes = || cols.next()?.parse::<u64>().ok()?.checked_mul(1024);
            let available = bytes()?;
            let used = bytes()?;
            let total = bytes()?;
            (total != 0).then(|| Volume {
                path: path.into(),
                total,
                used,
                available,
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preserves_spaces_and_reserved_blocks() {
        let disks = parse_df(
            "Filesystem 1024-blocks Used Available Capacity Mounted on\n/dev/a 100 55 40 58% /Volumes/My Data\ntmpfs 9 3 6 33% /run\noverlay 200 20 180 10% /\n",
        );
        assert_eq!(disks.len(), 2);
        assert_eq!(disks[0].path, std::path::Path::new("/Volumes/My Data"));
        assert_eq!(disks[0].used, 55 * 1024);
        assert_eq!(disks[0].available, 40 * 1024);
    }

    #[test]
    fn local_disk_has_plausible_capacity() {
        let disks = list().unwrap();
        assert!(!disks.is_empty());
        assert!(
            disks
                .iter()
                .all(|v| v.total > 0 && v.available <= v.total && v.path.is_absolute())
        );
    }
}
