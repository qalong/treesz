# TreeSZ

一个用 **Rust + GPUI** 从零实现的目录空间分析工具，界面参考 Zed 的高效紧凑桌面风格。它可能不是 TreeSize 的复制品，但目标一致：**快速看清磁盘空间被什么占用了**。

- 后台并行扫描，支持取消与实时进度
- 目录树 + 占比条 + Treemap 面积图，点击下钻
- 大文件 Top N、长期未访问文件、文件类型 / 年龄分布
- 一键导出当前视图为 CSV
- 列表 / 图表可拖拽调整比例，标题栏可单独隐藏面板
- 表格列宽可拖拽调整，右键表头勾选要显示的列；支持文件类型、创建日期、最后访问日期
- 点击列标题即可排序（再点一次切换升降序），无需单独排序工具栏
- 鼠标前进 / 后退侧键沿历史快速导航文件夹（返回上次选中的目录）
- 文件行与 Treemap 色块支持右键菜单（打开、在系统文件管理器中定位、复制路径、属性）
- 主题切换：跟随系统 / 深色 / 浅色，设置自动保存
- 标题栏「检查更新」按钮，通过 GitHub Releases 查询新版本；发现新版本时按钮高亮显示（仅一个提示），点击后「下载并安装」全自动完成下载、解压、替换与重启
- 扫描前校验目录路径（不存在 / 非文件夹 / 无权限都会明确提示）
- Treemap 配色：默认「越大越深」，可一键切回原有冷色渐变
- 暗黑科技风配色、自绘标题栏、无红色系视觉干扰

> 当前支持 **Windows 10 / 11**、**macOS 12+**（Apple Silicon / Intel）与 **Linux x86_64**（X11 / Wayland 桌面环境）。网络协议扫描和 Everything 加速仍在路线图中，尚未实现。

## 界面截图

![TreeSZ 主界面：左侧目录树 + 右侧 Treemap 面积图](assets/screenshot.png)

## 演示视频

https://github.com/user-attachments/assets/51a77869-da20-4645-824e-da83630ef8d6

> 约 28 秒，H.264 / AAC。上面的 GitHub 附件链接会在仓库页面自动渲染为播放器；仓库内另保留源文件 [assets/intro.mp4](assets/intro.mp4)（2 MB），便于离线查看或自行替换。

---

## 功能一览

### 空间分析

- **并行扫描**：基于 `rayon` 的后台遍历，扫描期间 UI 保持响应，可随时取消
- **目录树**：聚合显示大小、文件数、占比条、文件类型、创建/修改/最后访问日期，支持名称过滤；点击任一列标题排序（再点切换升降序）；列可右键勾选显示
- **Treemap 面积图**：按目录体积 squarify 布局；默认「越大越深」蓝紫渐变，也可切换为原有「越大越亮」冷色渐变，点击方块进入子目录

### 专项清理视角

- **大文件 Top N**：默认 Top 50，可切换 20 / 50 / 100 / 200
- **老文件 / 长期未访问大文件**：按大小阈值与闲置天数筛选，支持“最后访问 / 最后修改”两种基准；当系统未提供可用的访问时间时会给出提示
- **分布统计**：按扩展名或文件年龄分桶，展示文件数、占用空间与占比

### 效率细节

- 标题栏按钮带图标，支持选择目录、开始 / 取消扫描、导出 CSV、切换主题 / 图形配色和面板显隐
- 扫描结果可导出为 UTF-8 BOM 的 CSV，Excel 打开中文不乱码；导出在后台执行，大目录不卡 UI
- 不跟随符号链接，避免循环引用
- 主题、图形配色、列宽、列显隐、面板显隐、窗口位置与上次扫描路径写入配置文件：Windows `%APPDATA%\treesz\config.ini`、macOS `~/Library/Application Support/treesz/config.ini`、其他 Unix `~/.config/treesz/config.ini`
- 自绘标题栏与紧凑布局：Windows 使用 Win32 拖拽，Windows / Linux 的双击缩放由应用自己处理；macOS 保留系统标准红绿灯（左侧），自绘内容从红绿灯右侧开始，双击标题栏遵循系统"双击标题栏"设置
- 关闭最后一个窗口即退出应用（Windows / Linux）；macOS 遵循系统惯例需显式退出（⌘Q）
- Windows Release 为 GUI 子系统，双击启动不会弹出控制台窗口（`cargo run` 调试时保留）
- macOS 发布为 `.app` 应用包：Finder 双击 `.app` 以 GUI 方式启动、不弹控制台；直接双击 `target/release/treesz` 裸二进制会被 Terminal 打开，属于 macOS 正常行为，请用 `.app` 或 `./scripts/package-macos.sh --run` 启动

---

## 快速开始

### 环境要求

- Windows 10 / 11、macOS 12+（Apple Silicon / Intel）或 Linux x86_64（X11 / Wayland 桌面环境）
- Rust 工具链（Edition 2024，建议 Rust 1.85+）
- Git
- macOS 额外需要 Xcode Command Line Tools（`xcode-select --install`）
- Linux 额外需要 GPUI 的系统库（Debian / Ubuntu）：`libxkbcommon-dev libxkbcommon-x11-dev libwayland-dev libx11-dev libfontconfig1-dev libfreetype6-dev libssl-dev pkg-config cmake libudev-dev unzip`

### 构建与运行

```bash
git clone https://github.com/qalong/treesz.git
cd treesz
cargo run --release
```

如果你已经在项目目录里：

```bash
# Windows
cargo build --release
.\target\release\treesz.exe

# Linux
cargo build --release
./target/release/treesz

# macOS：打包成 .app 并启动（不弹控制台，推荐）
./scripts/package-macos.sh --run
# 只打包、不启动：
./scripts/package-macos.sh
# 生成可拖拽安装的 DMG（内含 TreeSZ.app + Applications 快捷方式）：
./scripts/package-macos.sh --dmg
# 交叉打包 Intel 版（在 Apple Silicon 上）：
./scripts/package-macos.sh --target x86_64-apple-darwin
```

> macOS 上若直接用 `./target/release/treesz` 或在终端 `cargo run`，终端窗口是启动方式本身带来的，不是程序弹窗；用 `.app` 启动即可获得和 Windows 一样的无控制台体验。

开发调试模式：

```bash
cargo run
cargo test
```

Release 配置使用 `opt-level = "s"`、`thin LTO`、`panic = "abort"` 和 `strip = "symbols"`，Windows 裸 exe 约 14 MB（实际大小随工具链版本变化）。CI 会打包三端四份 zip 与 macOS 两种架构的 DMG 安装包（完整清单见「发布与自动更新」）。DMG 打开后把 `TreeSZ.app` 拖到「应用程序」图标即可安装；Windows / Linux 的 zip 解压即用，macOS 的 zip 供应用内自动更新下载解压使用。

---

## 使用说明

1. 在标题栏路径框输入目录，按鼠标后退 / 前进侧键可回到上次浏览的文件夹；点击文件夹按钮选择目录，或按 Enter 开始扫描。
2. 扫描过程中可查看进度、已扫描文件数与体积，也可以随时取消。
3. 左侧面板默认显示目录树：点击行展开 / 收起，点击顶部列头排序，输入关键字过滤。
4. 右侧 Treemap 用面积表示体积、颜色深浅表示量级；点击色块下钻，点击“返回上级”回到父目录。
5. 切换到「大文件 / 老文件 / 分布」标签页查看专项结果；部分标签页提供阈值和视图切换。
6. 在表格列头上右键可勾选显示哪些列（大小、占比、文件数、类型、创建日期、修改日期、最后访问）；拖动列头右侧的窄条调整列宽，设置自动保存。
7. 标题栏右侧两个面板按钮可单独隐藏列表或图表；都隐藏时工作区中央会出现恢复按钮，不会卡死。
8. 在文件行或 Treemap 色块上右键，可打开文件 / 文件夹、在系统文件管理器（macOS 为 Finder，Linux 由 `xdg-open` 调用默认文件管理器）中定位、复制路径或查看属性。
9. 点击标题栏调色板按钮切换界面主题（跟随系统 / 深色 / 浅色），点击饼图按钮切换 Treemap 配色；点击导出按钮保存 CSV。

> 提示：Windows 默认策略可能不更新 NTFS 的最后访问时间。此时请在「老文件」面板切换到“最后修改”基准，以获得可靠结果。

---

## 技术栈

| 领域 | 选型 |
|------|------|
| 语言 | Rust 2024 Edition |
| UI | GPUI + gpui-kit 0.11 |
| 并发 | rayon |
| 文件对话框 | rfd |
| 窗口句柄 | raw-window-handle 0.6 |
| 图表 | 自实现 Squarified Treemap |
| 报表 | 自实现 CSV（UTF-8 BOM + RFC 4180 转义） |

代码结构：

```text
src/
├── main.rs       # UI、交互、窗口与标题栏
├── scanner.rs    # 文件系统扫描、聚合、取消
├── analysis.rs   # Top N、老文件、分布统计、CSV 字段
├── treemap.rs    # Squarify 布局算法
├── format.rs     # 体积、数量、日期格式化
├── config.rs     # 主题/配色/列宽/面板/窗口/路径设置持久化
└── platform.rs   # 平台兼容层：退出模式、标题栏/快捷键策略、自动更新解压替换、更新包命名
assets/
├── treesz.png      # 透明背景应用图标（源文件）
├── treesz.ico      # Windows 多尺寸图标（16–256px）
├── treesz.icns     # macOS 应用包图标
├── screenshot.png  # README 界面截图
└── intro.mp4       # README 演示视频
scripts/
└── package-macos.sh  # 把 release 二进制打包成 TreeSZ.app（可 --run 直接启动）
build.rs          # Windows 下通过 embed-resource 将图标嵌入可执行文件
```

完整路线图见 [ROADMAP.md](ROADMAP.md)。当前已完成：A1 大文件 Top N、A2 老文件分析、A3 分布统计、C1 CSV 导出、F3 符号链接不跟随。Everything 加速（A4）为暂缓的可选方案，SFTP / WebDAV / S3 等网络后端（D 组）处于规划阶段。

---

## 已知限制

- macOS 标题栏沿用系统标准红绿灯，界面细节（如紧凑行高）与 Windows / Linux 略有差异。
- macOS 需通过 `.app` 启动才能无控制台；直接运行裸二进制或 `cargo run` 会显示终端。
- Linux 版依赖 X11 / Wayland 桌面环境与字体配置，纯终端环境无法启动 GUI；应用内自动更新需要系统自带 `unzip`。
- 不跟随符号链接；硬链接可能重复计入体积（后续规划）。
- 最后访问时间依赖操作系统和文件系统策略，可能不准确。
- 不提供删除、移动、重命名等破坏性文件操作。
- 网络协议扫描、Everything 秒搜、快照对比、HTML 报告尚未实现。

---

## 测试

```bash
cargo test
```

目前包含 scanner、treemap、analysis、config、platform 等模块的单元测试，覆盖聚合大小、取消扫描、Treemap 覆盖与无重叠、Top N、筛选、分布聚合、CSV 转义、配置解析和平台策略。扫描本机真实目录的性能探测测试默认 `#[ignore]`，需要时用 `cargo test perf_probe -- --ignored --nocapture` 运行。

每次 push 到 `main` / `feature/**` 分支或提 PR 时，`.github/workflows/ci.yml` 会在 **Windows / macOS / Linux 三平台**并行执行 `cargo check`、`cargo test`、`cargo clippy -D warnings` 和 release 构建；任一平台失败即整条流程失败，保证三个系统的代码始终可用。Linux job 会自动安装 GPUI 所需的 X11 / Wayland 系统库。

---

## 发布与自动更新

发布新版本的标准流程：

```bash
# 1) 确认 Cargo.toml 的 version 已是目标版本，改动已合并并通过 CI
# 2) 打标签并推送（把 vX.Y.Z 换成目标版本号，发布由 GitHub Actions 自动完成）
git tag -a vX.Y.Z -m "vX.Y.Z"
git push origin main
git push origin vX.Y.Z
```

`.github/workflows/release.yml` 的流程：

1. **三平台验证门禁**：先在 Windows / macOS / Linux 上跑 `check` / `test` / `clippy -D warnings`，全部通过才继续。
2. **并行构建**：构建 Windows exe（校验 PE 子系统为 GUI、无控制台）、Linux 二进制（校验 ELF）与 macOS arm64 / x64 的 `TreeSZ.app`；三端分别打 zip，macOS 另生成 DMG 安装包。
3. **发布**：所有产物附加到 GitHub Release，自动生成 Release Notes（约 8–12 分钟）。

产物：

- `treesz-<版本>-windows-x64.zip`：Windows 便携版 exe，解压即用
- `treesz-<版本>-linux-x64.zip`：Linux 便携版二进制，解压即用
- `treesz-<版本>-macos-arm64.dmg`：Apple Silicon 版安装包，双击打开后拖拽 `TreeSZ.app` 到「应用程序」安装
- `treesz-<版本>-macos-x64.dmg`：Intel 版安装包，拖拽安装同上
- `treesz-<版本>-macos-arm64.zip` / `treesz-<版本>-macos-x64.zip`：对应架构的 `TreeSZ.app`，供应用内自动更新使用，一般用户无需下载

在 Actions 页面手动触发（`workflow_dispatch`）只构建产物、不发布，可用于校验打包。应用标题栏的「检查更新」按钮通过 GitHub Releases API 查询最新正式版，与当前版本（`Cargo.toml` 的 `version`）比较；发现新版本时按当前系统 / 架构选取对应 zip。点击「下载并安装」后全自动完成：下载更新包 → 解压 → 生成替换脚本 → 退出当前程序 → 脚本等待进程退出后替换应用并重启（Windows 替换 `treesz.exe`、Linux 替换 `treesz` 二进制、macOS 替换整个 `TreeSZ.app`）。下载包先写 `.part` 再原子改名，解压在系统临时目录进行；替换脚本用系统自带工具（Windows PowerShell `Expand-Archive`、Linux `unzip` + `sh`、macOS `ditto`），不引入额外依赖。

自动替换要求当前程序位于可写位置（如 `~/Applications`、`/Applications` 或用户目录）；若因权限等原因失败，界面会提示错误原因，此时可手动下载对应平台的 DMG（macOS，拖拽安装）或 zip（Windows / Linux，解压替换）处理。

---

## 许可证

项目暂未指定开源许可证；如需明确授权条款，请补充 `LICENSE` 文件。
