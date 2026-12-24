//! 平台兼容层：把各操作系统的窗口管理与桌面惯例集中在一处，
//! 让 UI / 扫描 / 分析等核心业务逻辑不感知具体 OS。
//!
//! 这里只处理「外壳」差异：退出模式、标题栏样式、窗口拖拽 / 缩放、
//! 快捷键与系统菜单、文件管理器定位、更新包命名。业务模块（analysis /
//! scanner / treemap / config）不依赖本模块。

use gpui_kit::*;

/// 本项目支持的桌面平台。在编译期由 `target_os` 决定，无运行时开销。
// 每个平台编译期只会构造其中一个变体；其余变体在单个平台上是死代码。
#[allow(dead_code)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Platform {
    Macos,
    Windows,
    Linux,
}

impl Platform {
    pub const fn current() -> Self {
        #[cfg(target_os = "macos")]
        {
            Platform::Macos
        }
        #[cfg(windows)]
        {
            Platform::Windows
        }
        #[cfg(all(not(target_os = "macos"), not(windows)))]
        {
            Platform::Linux
        }
    }
}

pub const PLATFORM: Platform = Platform::current();

/// 是否显示系统原生红绿灯（仅 macOS）。其他平台使用自绘窗口按钮。
pub const fn uses_native_traffic_lights() -> bool {
    matches!(PLATFORM, Platform::Macos)
}

/// 标题栏左侧留白：macOS 要为红绿灯让位，其他平台用紧凑留白。
pub fn titlebar_left_padding() -> f32 {
    if uses_native_traffic_lights() { 80.0 } else { 8.0 }
}

/// 应用退出策略：
/// - macOS 遵循系统惯例——关闭窗口不退出，Cmd+Q 才退出（`Explicit`）。
/// - Windows / Linux 保持各自默认——关闭最后一个窗口即退出。
pub fn quit_mode() -> QuitMode {
    match PLATFORM {
        Platform::Macos => QuitMode::Explicit,
        Platform::Windows | Platform::Linux => QuitMode::LastWindowClosed,
    }
}

/// The single Windows window must outlive pending accessibility queries.
/// End the GPUI event loop before the native WM_CLOSE destroys its HWND.
pub fn configure_main_close(window: &Window, cx: &App) {
    if PLATFORM == Platform::Windows {
        window.on_window_should_close(cx, |_, cx| {
            cx.quit();
            false
        });
    }
}

pub fn close_main(window: &mut Window, cx: &App) {
    if PLATFORM == Platform::Windows {
        cx.quit();
    } else {
        window.remove_window();
    }
}

/// 更新包文件名后缀，按 OS + CPU 架构选择。
pub fn release_asset_suffix() -> &'static str {
    match (PLATFORM, std::env::consts::ARCH) {
        (Platform::Macos, "aarch64") => "macos-arm64.zip",
        (Platform::Macos, "x86_64") => "macos-x64.zip",
        (Platform::Windows, "aarch64") => "windows-arm64.zip",
        (Platform::Windows, "x86_64") => "windows-x64.zip",
        (Platform::Windows, _) => "windows-portable.zip",
        (Platform::Linux, "x86_64") => "linux-x64.zip",
        (Platform::Linux, _) => "linux-portable.zip",
        (Platform::Macos, _) => "macos-portable.zip",
    }
}

/// 标题栏空白处双击是否交给系统原生处理。
/// macOS 遵循 AppKit 的「双击标题栏」设置；Windows / Linux 由应用自己切换缩放，
/// 具体实现见 main.rs 的 `toggle_window_zoom`（Windows 用 Win32 以支持还原最大化）。
pub const fn uses_native_titlebar_double_click() -> bool {
    matches!(PLATFORM, Platform::Macos)
}

/// 启动时的窗口边界。macOS 不持久化「缩放后」的尺寸，交给打开窗口后的
/// `zoom_window()` 恢复；其他平台直接还原原生的最大化状态。
pub fn initial_window_bounds(bounds: Bounds<Pixels>, maximized: bool) -> WindowBounds {
    match PLATFORM {
        Platform::Macos => WindowBounds::Windowed(bounds),
        Platform::Windows | Platform::Linux => {
            if maximized {
                WindowBounds::Maximized(bounds)
            } else {
                WindowBounds::Windowed(bounds)
            }
        }
    }
}

/// 标题栏选项：macOS 在左上角留出红绿灯位置，其他平台不用。
pub fn titlebar_options() -> TitlebarOptions {
    TitlebarOptions {
        title: None,
        appears_transparent: true,
        traffic_light_position: if uses_native_traffic_lights() {
            Some(point(px(9.), px(9.)))
        } else {
            None
        },
    }
}

/// 让 macOS 的 AppKit 保留原生红绿灯，并告知系统自绘标题栏自行处理拖拽。
pub fn apply_titlebar_policy(options: &mut WindowOptions) {
    if PLATFORM == Platform::Macos {
        options.app_owns_titlebar_drag = true;
    }
}

/// 窗口创建后恢复最大化状态。macOS 需要显式 zoom（边界里无法表达缩放），
/// 其他平台已在 `initial_window_bounds` 里还原。
pub fn restore_window_state(window: &mut Window, maximized: bool) {
    if PLATFORM == Platform::Macos && maximized {
        window.zoom_window();
    }
}

/// 应用级快捷键与系统菜单。
///
/// Windows / Linux 沿用系统默认（Alt+F4 关窗等），无需注册额外快捷键。
/// macOS 必须显式注册 Cmd+Q / Cmd+W，否则 AppKit 不会产生这两个动作：
/// - `Cmd+Q` 退出应用（经 `App::quit()` 走平台标准终止流程）
/// - `Cmd+W` 关闭当前窗口；macOS 退出模式为 Explicit，关窗不退出
pub fn register_app_actions(cx: &mut App) {
    cx.on_action(|_: &QuitApp, cx: &mut App| cx.quit());
    cx.on_action(|_: &CloseWindow, cx: &mut App| {
        if let Some(window) = cx.active_window() {
            let _ = window.update(cx, |_, window, _| window.remove_window());
        }
    });

    if PLATFORM != Platform::Macos {
        return;
    }

    // 必须在 set_menus 之前绑定，macOS 才会把 ⌘Q / ⌘W 显示到菜单项上。
    cx.bind_keys([
        KeyBinding::new("cmd-q", QuitApp {}, None),
        KeyBinding::new("cmd-w", CloseWindow {}, None),
    ]);
    cx.set_menus([Menu::new("TreeSZ").items([
        MenuItem::action("关闭窗口", CloseWindow {}),
        MenuItem::separator(),
        MenuItem::action("退出 TreeSZ", QuitApp {}),
    ])]);
}

gpui_kit::actions!(treesz, [QuitApp, CloseWindow]);

// ===== 自动更新：解压、替换当前应用、重启 =====
//
// 运行中的程序无法直接覆盖自身（Windows 锁定 exe，macOS 的 .app 也不宜热替换），
// 因此统一采用「后台脚本」方案：
//   1. 后台线程解压更新包到临时目录；
//   2. 生成平台脚本，脚本先等待当前 PID 退出，再替换应用并重启；
//   3. 主进程启动脚本（脱离父进程）后调用 cx.quit()；
//   4. 脚本接管后续替换与重启。
// 解压与替换都在脚本里执行，主进程只负责准备与触发退出。

/// 更新临时目录（系统 temp 下固定位置，每次准备前重建）。
fn update_temp_dir() -> std::path::PathBuf {
    std::env::temp_dir().join("treesz-auto-update")
}

/// 解压 release zip 到目标目录。使用系统自带工具，避免引入 zip 依赖
/// （项目要求 `--offline` 构建，本地未缓存 zip crate）。
fn unpack_release(zip: &std::path::Path, dest: &std::path::Path) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    {
        // ditto 保留 .app 的资源分支与权限位，比 unzip 更适合应用包。
        let status = std::process::Command::new("ditto")
            .args(["-x", "-k"])
            .arg(zip)
            .arg(dest)
            .status()
            .map_err(|err| format!("无法运行 ditto 解压：{}", err))?;
        if !status.success() {
            return Err(format!("解压更新包失败（ditto {:?}）", status.code()));
        }
    }
    #[cfg(windows)]
    {
        let zip_str = zip.to_string_lossy().replace('\'', "''");
        let dest_str = dest.to_string_lossy().replace('\'', "''");
        let script = format!(
            "Expand-Archive -LiteralPath '{zip}' -DestinationPath '{dest}' -Force",
            zip = zip_str,
            dest = dest_str,
        );
        let status = std::process::Command::new("powershell")
            .args(["-NoProfile", "-NonInteractive", "-Command", &script])
            .status()
            .map_err(|err| format!("无法运行 PowerShell 解压：{}", err))?;
        if !status.success() {
            return Err(format!("解压更新包失败（PowerShell {:?}）", status.code()));
        }
    }
    #[cfg(all(not(target_os = "macos"), not(windows)))]
    {
        // Linux 桌面普遍自带 unzip；用 -o 静默覆盖旧文件。
        let status = std::process::Command::new("unzip")
            .arg("-o")
            .arg(zip)
            .arg("-d")
            .arg(dest)
            .status()
            .map_err(|err| format!("无法运行 unzip 解压：{}", err))?;
        if !status.success() {
            return Err(format!("解压更新包失败（unzip {:?}）", status.code()));
        }
    }
    let _ = (zip, dest);
    Ok(())
}

/// 单引号包裹路径并转义内部单引号，供 sh 脚本安全使用（macOS / Linux）。
#[cfg(not(windows))]
fn sh_quote(path: &std::path::Path) -> String {
    format!("'{}'", path.to_string_lossy().replace('\'', "'\\''"))
}

/// 从可执行文件向上查找 .app 包根目录（Contents/MacOS/treesz → TreeSZ.app）。
#[cfg(target_os = "macos")]
fn macos_app_bundle(exe: &std::path::Path) -> Option<std::path::PathBuf> {
    let mut current = exe.parent();
    while let Some(dir) = current {
        if dir.extension().and_then(|ext| ext.to_str()) == Some("app") {
            return Some(dir.to_path_buf());
        }
        current = dir.parent();
    }
    None
}

/// macOS 替换整个 .app 包的脚本（发布版）。
#[cfg(target_os = "macos")]
fn render_macos_app_script(
    old_app: &std::path::Path,
    new_app: &std::path::Path,
    pid: u32,
    temp: &std::path::Path,
) -> String {
    format!(
        "#!/bin/sh\n\
pid={pid}\n\
old={old}\n\
new={new}\n\
tmp={temp}\n\
while kill -0 \"$pid\" 2>/dev/null; do sleep 0.2; done\n\
if [ -d \"$old\" ]; then [ ! -e \"$old.old\" ] && mv \"$old\" \"$old.old\" || exit 1; fi\n\
if ! mv \"$new\" \"$old\"; then\n\
  [ -d \"$old.old\" ] && mv \"$old.old\" \"$old\"\n\
  exit 1\n\
fi\n\
[ -d \"$old.old\" ] && rm -rf \"$old.old\"\n\
xattr -cr \"$old\" 2>/dev/null || true\n\
open \"$old\"\n\
rm -rf \"$tmp\"\n\
rm -f \"$0\"\n",
        pid = pid,
        old = sh_quote(old_app),
        new = sh_quote(new_app),
        temp = sh_quote(temp),
    )
}

/// macOS 仅替换裸二进制的脚本（开发 / 非 .app 运行场景）。
#[cfg(target_os = "macos")]
fn render_macos_bin_script(
    old_bin: &std::path::Path,
    new_bin: &std::path::Path,
    pid: u32,
    temp: &std::path::Path,
) -> String {
    format!(
        "#!/bin/sh\n\
pid={pid}\n\
old={old}\n\
new={new}\n\
tmp={temp}\n\
while kill -0 \"$pid\" 2>/dev/null; do sleep 0.2; done\n\
cp -p \"$old\" \"$old.bak\" || exit 1\n\
cp -f \"$new\" \"$old\" || {{ cp -p \"$old.bak\" \"$old\"; exit 1; }}\n\
chmod +x \"$old\" || {{ cp -p \"$old.bak\" \"$old\"; exit 1; }}\n\
nohup \"$old\" >/dev/null 2>&1 &\n\
rm -rf \"$tmp\"\n\
rm -f \"$0\"\n",
        pid = pid,
        old = sh_quote(old_bin),
        new = sh_quote(new_bin),
        temp = sh_quote(temp),
    )
}

/// Linux 替换裸二进制并重启的 sh 脚本。等待 PID 退出后覆盖并后台重启。
#[cfg(all(not(target_os = "macos"), not(windows)))]
fn render_linux_script(
    old_bin: &std::path::Path,
    new_bin: &std::path::Path,
    pid: u32,
    temp: &std::path::Path,
) -> String {
    format!(
        "#!/bin/sh\n\
pid={pid}\n\
old={old}\n\
new={new}\n\
tmp={temp}\n\
while kill -0 \"$pid\" 2>/dev/null; do sleep 0.2; done\n\
cp -p \"$old\" \"$old.bak\" || exit 1\n\
cp -f \"$new\" \"$old\" || {{ cp -p \"$old.bak\" \"$old\"; exit 1; }}\n\
chmod +x \"$old\" || {{ cp -p \"$old.bak\" \"$old\"; exit 1; }}\n\
nohup \"$old\" >/dev/null 2>&1 &\n\
rm -rf \"$tmp\"\n\
rm -f \"$0\"\n",
        pid = pid,
        old = sh_quote(old_bin),
        new = sh_quote(new_bin),
        temp = sh_quote(temp),
    )
}

/// Windows 替换 exe 并重启的批处理脚本。等待 PID 退出后用新 exe 覆盖旧 exe。
#[cfg(windows)]
fn render_windows_script(
    old_exe: &std::path::Path,
    new_exe: &std::path::Path,
    pid: u32,
    temp: &std::path::Path,
) -> String {
    format!(
        "@echo off\n\
set \"PID={pid}\"\n\
set \"OLD={old}\"\n\
set \"NEW={new}\"\n\
set \"TMP={temp}\"\n\
:wait\n\
tasklist /FI \"PID eq %PID%\" 2>NUL | findstr /C:\" %PID% \" >NUL\n\
if %ERRORLEVEL% EQU 0 (\n\
  ping -n 2 127.0.0.1 >NUL\n\
  goto wait\n\
)\n\
copy /Y \"%OLD%\" \"%OLD%.bak\" >NUL || goto cleanup\n\
copy /Y \"%NEW%\" \"%OLD%\" >NUL || goto rollback\n\
start \"\" \"%OLD%\" || goto rollback\n\
goto cleanup\n\
:rollback\n\
copy /Y \"%OLD%.bak\" \"%OLD%\" >NUL && start \"\" \"%OLD%\"\n\
:cleanup\n\
rmdir /S /Q \"%TMP%\" 2>NUL\n\
del /F /Q \"%~f0\" 2>NUL\n",
        pid = pid,
        old = old_exe.to_string_lossy(),
        new = new_exe.to_string_lossy(),
        temp = temp.to_string_lossy(),
    )
}

/// 准备自动更新：解压更新包、生成替换脚本，返回脚本路径。
/// 调用方随后启动该脚本并退出当前应用。
pub fn prepare_update(zip: &std::path::Path, pid: u32) -> Result<std::path::PathBuf, String> {
    let temp = update_temp_dir();
    if temp.exists() {
        let _ = std::fs::remove_dir_all(&temp);
    }
    std::fs::create_dir_all(&temp)
        .map_err(|err| format!("无法创建更新临时目录：{}", err))?;
    unpack_release(zip, &temp)?;

    #[cfg(target_os = "macos")]
    {
        let new_app = temp.join("TreeSZ.app");
        let exe = std::env::current_exe().map_err(|err| format!("无法定位当前程序：{}", err))?;
        let script_path = std::env::temp_dir().join("treesz-update-install.sh");
        let script = if let Some(old_app) = macos_app_bundle(&exe) {
            if !new_app.is_dir() {
                return Err("更新包中缺少 TreeSZ.app".to_string());
            }
            render_macos_app_script(&old_app, &new_app, pid, &temp)
        } else {
            let new_bin = new_app.join("Contents/MacOS/treesz");
            if !new_bin.is_file() {
                return Err("更新包中缺少可执行文件".to_string());
            }
            render_macos_bin_script(&exe, &new_bin, pid, &temp)
        };
        std::fs::write(&script_path, script)
            .map_err(|err| format!("无法写入更新脚本：{}", err))?;
        Ok(script_path)
    }

    #[cfg(windows)]
    {
        let new_exe = temp.join("treesz.exe");
        if !new_exe.is_file() {
            return Err("更新包中缺少 treesz.exe".to_string());
        }
        let old_exe = std::env::current_exe().map_err(|err| format!("无法定位当前程序：{}", err))?;
        let script_path = std::env::temp_dir().join("treesz-update-install.bat");
        std::fs::write(&script_path, render_windows_script(&old_exe, &new_exe, pid, &temp))
            .map_err(|err| format!("无法写入更新脚本：{}", err))?;
        Ok(script_path)
    }

    #[cfg(all(not(target_os = "macos"), not(windows)))]
    {
        let new_bin = temp.join("treesz");
        if !new_bin.is_file() {
            return Err("更新包中缺少 treesz 可执行文件".to_string());
        }
        let old_bin = std::env::current_exe().map_err(|err| format!("无法定位当前程序：{}", err))?;
        let script_path = std::env::temp_dir().join("treesz-update-install.sh");
        std::fs::write(&script_path, render_linux_script(&old_bin, &new_bin, pid, &temp))
            .map_err(|err| format!("无法写入更新脚本：{}", err))?;
        Ok(script_path)
    }
}

/// 脱离当前进程启动更新脚本。脚本会自行等待本进程退出后完成替换与重启。
pub fn launch_update_script(script: &std::path::Path) -> Result<(), String> {
    #[cfg(windows)]
    {
        let command = format!("start \"\" \"{}\"", script.to_string_lossy());
        std::process::Command::new("cmd")
            .args(["/C", &command])
            .spawn()
            .map_err(|err| format!("无法启动更新脚本：{}", err))?;
    }
    #[cfg(not(windows))]
    {
        std::process::Command::new("sh")
            .arg(script)
            .spawn()
            .map_err(|err| format!("无法启动更新脚本：{}", err))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    // gpui_kit::prelude 导出 `test` 宏；这里只显式导入被测项，
    // 避免 `#[test]` 被解析成 gpui 的宏而递归展开。
    use super::{
        Platform, PLATFORM, quit_mode, release_asset_suffix, titlebar_left_padding,
        uses_native_traffic_lights,
    };
    use gpui_kit::QuitMode;

    #[cfg(target_os = "macos")]
    #[test]
    fn app_bundle_walks_up_from_executable() {
        let exe = std::path::Path::new("/Applications/TreeSZ.app/Contents/MacOS/treesz");
        assert_eq!(
            super::macos_app_bundle(exe),
            Some(std::path::PathBuf::from("/Applications/TreeSZ.app"))
        );
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn app_bundle_none_for_plain_binary() {
        assert_eq!(
            super::macos_app_bundle(std::path::Path::new("/usr/local/bin/treesz")),
            None
        );
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_app_script_waits_then_replaces_and_reopens() {
        let script = super::render_macos_app_script(
            std::path::Path::new("/Applications/TreeSZ.app"),
            std::path::Path::new("/tmp/treesz-auto-update/TreeSZ.app"),
            4242,
            std::path::Path::new("/tmp/treesz-auto-update"),
        );
        assert!(script.contains("kill -0 \"$pid\""));
        assert!(script.contains("mv \"$new\" \"$old\""));
        assert!(script.contains("open \"$old\""));
        assert!(script.contains("pid=4242"));
    }

    #[cfg(windows)]
    #[test]
    fn windows_script_waits_then_copies_and_starts() {
        let script = super::render_windows_script(
            std::path::Path::new("C:\\Program Files\\TreeSZ\\treesz.exe"),
            std::path::Path::new("C:\\Temp\\treesz-auto-update\\treesz.exe"),
            4242,
            std::path::Path::new("C:\\Temp\\treesz-auto-update"),
        );
        assert!(script.contains("set \"PID=4242\""));
        assert!(script.contains("tasklist /FI \"PID eq %PID%\""));
        assert!(script.contains("copy /Y \"%NEW%\" \"%OLD%\""));
        assert!(script.contains("start \"\" \"%OLD%\""));
    }

    #[cfg(all(not(target_os = "macos"), not(windows)))]
    #[test]
    fn linux_script_waits_then_copies_and_restarts() {
        let script = super::render_linux_script(
            std::path::Path::new("/usr/local/bin/treesz"),
            std::path::Path::new("/tmp/treesz-auto-update/treesz"),
            4242,
            std::path::Path::new("/tmp/treesz-auto-update"),
        );
        assert!(script.contains("kill -0 \"$pid\""));
        assert!(script.contains("cp -f \"$new\" \"$old\""));
        assert!(script.contains("chmod +x \"$old\""));
        assert!(script.contains("nohup \"$old\""));
        assert!(script.contains("pid=4242"));
    }

    #[test]
    fn quit_mode_matches_platform_convention() {
        match PLATFORM {
            Platform::Macos => assert_eq!(quit_mode(), QuitMode::Explicit),
            Platform::Windows | Platform::Linux => {
                assert_eq!(quit_mode(), QuitMode::LastWindowClosed)
            }
        }
    }

    #[test]
    fn traffic_lights_only_on_macos() {
        assert_eq!(uses_native_traffic_lights(), PLATFORM == Platform::Macos);
        let padding = titlebar_left_padding();
        if PLATFORM == Platform::Macos {
            assert!(padding > 8.0);
        } else {
            assert_eq!(padding, 8.0);
        }
    }

    #[test]
    fn asset_suffix_matches_target() {
        let suffix = release_asset_suffix();
        match PLATFORM {
            Platform::Macos => assert!(suffix.starts_with("macos-")),
            Platform::Windows => assert!(suffix.starts_with("windows-")),
            Platform::Linux => assert_eq!(suffix, "linux-x64.zip"),
        }
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_uses_explicit_quit_and_traffic_lights() {
        assert_eq!(PLATFORM, Platform::Macos);
        assert_eq!(quit_mode(), QuitMode::Explicit);
        assert!(uses_native_traffic_lights());
    }
}
