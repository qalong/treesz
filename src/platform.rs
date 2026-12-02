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

/// 更新包文件名后缀，按 OS + CPU 架构选择。
pub fn release_asset_suffix() -> &'static str {
    match (PLATFORM, std::env::consts::ARCH) {
        (Platform::Macos, "aarch64") => "macos-arm64.zip",
        (Platform::Macos, "x86_64") => "macos-x64.zip",
        (Platform::Windows, "aarch64") => "windows-arm64.zip",
        (Platform::Windows, "x86_64") => "windows-x64.zip",
        (Platform::Windows, _) => "windows-portable.zip",
        (Platform::Linux, _) => "portable.zip",
        (Platform::Macos, _) => "macos-portable.zip",
    }
}

/// 在系统文件管理器中定位到下载文件。
pub fn reveal_in_file_manager(path: &std::path::Path) {
    match PLATFORM {
        Platform::Windows => {
            let _ = std::process::Command::new("explorer").arg(path).spawn();
        }
        Platform::Macos => {
            let _ = std::process::Command::new("open").arg("-R").arg(path).spawn();
        }
        // Linux 桌面环境差异较大：xdg-open 打开目录本身，行为最接近「定位」。
        Platform::Linux => {
            if let Some(parent) = path.parent() {
                let _ = std::process::Command::new("xdg-open").arg(parent).spawn();
            }
        }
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

#[cfg(test)]
mod tests {
    // gpui_kit::prelude 导出 `test` 宏；这里只显式导入被测项，
    // 避免 `#[test]` 被解析成 gpui 的宏而递归展开。
    use super::{Platform, PLATFORM, quit_mode, release_asset_suffix, titlebar_left_padding, uses_native_traffic_lights};
    use gpui_kit::QuitMode;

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
            Platform::Linux => assert_eq!(suffix, "portable.zip"),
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
