//! 本地文件日志。不引入任何第三方依赖，保持二进制小巧。
//!
//! Windows 上日志默认写在可执行文件旁的 `logs/treesz.log`，不可写时回退到
//! `%APPDATA%/treesz/logs/`；macOS 上写在 `~/Library/Logs/treesz/`（应用包内
//! 通常不可写，因此用户目录优先），其他 Unix 回退到 `~/.config/treesz/logs/`。
//! 文件超过 1 MiB 时轮转一次为 `treesz.log.1`，磁盘占用上限约 2 MiB。

use std::fs::{self, File, OpenOptions};
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, Once, OnceLock};
#[cfg(not(windows))]
use std::time::{SystemTime, UNIX_EPOCH};

const MAX_LOG_BYTES: u64 = 1024 * 1024;

static WRITER: OnceLock<Mutex<BufWriter<File>>> = OnceLock::new();
static PANIC_HOOK: Once = Once::new();

/// 在 `main` 开头调用一次。失败时静默降级（无控制台的 release 不该报错）。
pub fn init() {
    if let Some(file) = open_log() {
        let _ = WRITER.set(Mutex::new(BufWriter::with_capacity(4096, file)));
    }
    install_panic_hook();
}

pub fn info(message: impl AsRef<str>) {
    write_line("INFO", message.as_ref());
}

pub fn warn(message: impl AsRef<str>) {
    write_line("WARN", message.as_ref());
}

pub fn error(message: impl AsRef<str>) {
    write_line("ERROR", message.as_ref());
}

#[cfg(target_os = "macos")]
fn mac_log_dirs_in(home: &Path) -> Vec<PathBuf> {
    vec![
        home.join("Library").join("Logs").join("treesz"),
        home.join("Library")
            .join("Application Support")
            .join("treesz")
            .join("logs"),
        home.join(".config").join("treesz").join("logs"),
    ]
}

/// Candidate log directories, in priority order. The executable directory is
/// last on macOS so a bundled `.app` is never modified at runtime.
pub(crate) fn log_dirs() -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = Vec::new();
    #[cfg(target_os = "macos")]
    if let Some(home) = std::env::var_os("HOME") {
        dirs.extend(mac_log_dirs_in(Path::new(&home)));
    }
    #[cfg(windows)]
    if let Some(appdata) = std::env::var_os("APPDATA") {
        dirs.push(PathBuf::from(appdata).join("treesz").join("logs"));
    }
    #[cfg(all(not(windows), not(target_os = "macos")))]
    if let Some(home) = std::env::var_os("HOME") {
        dirs.push(PathBuf::from(home).join(".config").join("treesz").join("logs"));
    }
    if let Ok(exe) = std::env::current_exe()
        && let Some(parent) = exe.parent()
    {
        dirs.push(parent.join("logs"));
    }
    dirs
}

/// 选第一个可写的目录并打开日志文件；每次启动只做一次元数据检查。
fn open_log() -> Option<File> {
    for dir in log_dirs() {
        if fs::create_dir_all(&dir).is_err() {
            continue;
        }
        let path = dir.join("treesz.log");
        rotate(&path, &dir);
        if let Ok(file) = OpenOptions::new().create(true).append(true).open(&path) {
            return Some(file);
        }
    }
    None
}

fn rotate(path: &Path, dir: &Path) {
    let Ok(meta) = fs::metadata(path) else {
        return;
    };
    if meta.len() < MAX_LOG_BYTES {
        return;
    }
    let backup = dir.join("treesz.log.1");
    let _ = fs::remove_file(&backup);
    let _ = fs::rename(path, &backup);
}

fn write_line(level: &str, message: &str) {
    let Some(writer) = WRITER.get() else {
        return;
    };
    // 其他线程 panic 时可能留下中毒的锁；日志本身不该因此失效。
    let mut guard = writer.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    let _ = writeln!(guard, "{} [{}] {}", timestamp(), level, message);
    // 每条立即落盘：进程被强杀或 panic=abort 时也不会丢失已记录的事件。
    let _ = guard.flush();
}

/// panic 发生时写一条 PANIC 日志，再交给原有 hook（保留 stderr 输出）。
fn install_panic_hook() {
    PANIC_HOOK.call_once(|| {
        let previous = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            let payload = info.payload();
            let mut message = if let Some(text) = payload.downcast_ref::<&str>() {
                (*text).to_string()
            } else if let Some(text) = payload.downcast_ref::<String>() {
                text.clone()
            } else {
                "unknown panic".to_string()
            };
            if let Some(location) = info.location() {
                message.push_str(&format!(" @ {}:{}", location.file(), location.line()));
            }
            write_line("PANIC", &message);
            previous(info);
        }));
    });
}

#[cfg(windows)]
#[repr(C)]
#[derive(Default)]
struct WinSystemTime {
    w_year: u16,
    w_month: u16,
    w_day_of_week: u16,
    w_day: u16,
    w_hour: u16,
    w_minute: u16,
    w_second: u16,
    w_milliseconds: u16,
}

#[cfg(windows)]
unsafe extern "system" {
    fn GetLocalTime(lpSystemTime: *mut WinSystemTime);
}

#[cfg(windows)]
fn timestamp() -> String {
    let mut time = WinSystemTime::default();
    unsafe { GetLocalTime(&mut time) };
    format!(
        "{:04}-{:02}-{:02} {:02}:{:02}:{:02}",
        time.w_year, time.w_month, time.w_day, time.w_hour, time.w_minute, time.w_second
    )
}

#[cfg(not(windows))]
fn timestamp() -> String {
    let seconds = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let (year, month, day, hour, minute, second) = utc_parts(seconds);
    format!("{year:04}-{month:02}-{day:02} {hour:02}:{minute:02}:{second:02}Z")
}

/// Unix 秒 → UTC 年月日时分秒（无需时间库）。
#[cfg(not(windows))]
fn utc_parts(seconds: u64) -> (i64, i64, i64, u64, u64, u64) {
    let days = (seconds / 86_400) as i64;
    let remainder = seconds % 86_400;
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let year = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = mp + if mp < 10 { 3 } else { -9 };
    (
        year + if month <= 2 { 1 } else { 0 },
        month,
        day,
        remainder / 3600,
        (remainder % 3600) / 60,
        remainder % 60,
    )
}

#[cfg(all(test, not(windows)))]
mod tests {
    use super::*;

    #[test]
    fn utc_parts_converts_known_instant() {
        assert_eq!(utc_parts(0), (1970, 1, 1, 0, 0, 0));
        assert_eq!(utc_parts(1_736_928_000), (2025, 1, 15, 8, 0, 0));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_logs_prefer_user_library() {
        let dirs = mac_log_dirs_in(Path::new("/Users/alice"));
        assert_eq!(dirs[0], PathBuf::from("/Users/alice/Library/Logs/treesz"));
        assert!(dirs.iter().all(|dir| dir.starts_with("/Users/alice")));
    }
}
