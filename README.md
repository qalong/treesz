# TreeSZ

一个用 **Rust + GPUI** 从零实现的目录空间分析工具，界面参考 Zed 的高效紧凑桌面风格。它可能不是 TreeSize 的复制品，但目标一致：**快速看清磁盘空间被什么占用了**。

- 后台并行扫描，支持取消与实时进度
- 目录树 + 占比条 + Treemap 面积图，点击下钻
- 大文件 Top N、长期未访问文件、文件类型 / 年龄分布
- 一键导出当前视图为 CSV
- 列表 / 图表可拖拽调整比例，从「布局」切换双栏、仅列表或仅树图
- 表格列宽可拖拽调整，右键表头勾选要显示的列；支持文件类型、创建日期、最后访问日期
- 点击列标题即可排序（再点一次切换升降序），无需单独排序工具栏
- 鼠标前进 / 后退侧键沿历史快速导航文件夹（返回上次选中的目录）
- 文件行与 Treemap 色块支持右键菜单（打开、在系统文件管理器中定位、复制路径、属性）
- 主题切换：跟随系统 / 深色 / 浅色，设置自动保存
- 标题栏「检查更新」按钮，通过 GitHub Releases 查询新版本；发现新版本时按钮高亮显示（仅一个提示），点击后「下载并安装」全自动完成下载、解压、替换与重启
- 扫描前校验目录路径（不存在 / 非文件夹 / 无权限都会明确提示）
- Treemap 配色：默认「越大越深」，可一键切回原有冷色渐变
- 暗黑科技风配色、自绘标题栏、无红色系视觉干扰

> 当前支持 **Windows 10 / 11**、**macOS 12+**（Apple Silicon / Intel）与 **Linux x86_64**（X11 / Wayland 桌面环境）。网络扫描从磁盘首页或导航栏「工具」进入，Everything 加速仍暂缓。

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

- 标题栏用于选择目录、开始或停止扫描、设置主题与语言。结果页的「布局」「工具」「导出」按用途分组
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

启动后，首页按本地磁盘展示总容量、已用空间、可用空间和使用率。点击「扫描」分析整个磁盘，或点「选择目录」缩小扫描范围。首页按 F5 重新获取容量。Windows 仅枚举本地固定盘和可用的移动盘，不自动探测网络驱动器。

顶部固定显示「磁盘首页」和「扫描结果」。首次扫描前结果页不可用。点击标签或按 Ctrl+1 / Ctrl+2 切换页面，macOS 也可使用 Command+1 / Command+2。切换页面不会重新扫描，也不会主动停止监控。

- 首页「当前结果」右侧的「返回结果」可继续查看上次分析，保留筛选和目录展开状态。点击收藏或最近列表中的路径会发起新的扫描，替换当前结果。
- 首页保留最近 8 个不同的扫描根目录。点击「收藏」可固定目录。「清空记录」清除最近列表和上次路径，保留收藏及运行日志。
- 「工具」按当前页面显示可用操作。需要文件分析、监控、快照对比时，先切换到「扫描结果」。按 Esc 可以关闭网络地址栏或排除规则编辑栏。

### 结果页操作

1. 按 Ctrl+L 聚焦标题栏路径框，输入目录。按鼠标后退 / 前进侧键可回到上次浏览的文件夹；点击文件夹按钮选择目录，或按 Enter 开始扫描。
2. 扫描时状态栏显示已处理项数（含目录）、累计体积、平均速度、异常总数和最近处理的目录。可随时取消。扫描完成后可预览前 5 条异常，并导出最多 1000 条文本明细。
3. 左侧面板默认显示目录树。点击行展开或收起，点击列头排序。按 Ctrl+F 聚焦目录筛选框，输入关键词过滤。没有匹配项时点击「清除筛选」即可恢复目录树。
4. 右侧 Treemap 用面积表示体积、颜色深浅表示量级；点击色块下钻，点击“返回上级”回到父目录。
5. 切换到「大文件 / 老文件 / 分布」标签页查看专项结果；部分标签页提供阈值和视图切换。
6. 在表格列头上右键可勾选显示哪些列（大小、占比、文件数、类型、创建日期、修改日期、最后访问）；拖动列头右侧的窄条调整列宽，设置自动保存。窄窗口下优先保留名称列空间，其余列自动收窄，空间仍不足时可以横向滚动。
7. 导航栏右侧「布局」提供「列表与树图」「仅列表」「仅树图」，选择后自动保存。
8. 在目录、大文件、老文件列表或树图色块上右键，操作对象始终是右键指向的项目。右键文件夹可刷新该文件夹、收藏或取消收藏，右键文件可刷新所在文件夹。「在目录树中定位」打开列表、清除筛选、展开上级并选中对应项目。菜单也提供打开、打开所在位置、复制名称、复制路径和属性。
   - 本地子项目可选择「删除到回收站…」，先核对完整路径和扫描大小。文件夹会连同筛选隐藏或扫描时排除的内容一起移走。点击「取消」或按 Esc 可退出确认。完成后自动刷新父目录，沿用普通刷新与全量刷新规则。
   - 扫描根目录、远程结果与离线快照不提供删除。路径包含链接、目标已变化、系统回收站不可用时，请按提示处理。Windows 仅支持本地固定磁盘，Linux 需安装提供 `gio trash` 的桌面组件。程序不提供永久删除选项。
9. 在标题栏外观菜单切换主题和语言。在树图标题右侧选择着色依据及配色。在「导出」菜单选择 CSV、HTML 或每小时生成报告。
10. 点击「工具」→「排除规则」，用分号分隔多个规则，例如 `.git/;node_modules/;*.log;Thumbs.db`。末尾带斜杠只匹配目录，`*.log` 只匹配文件后缀，普通名称精确匹配文件或目录。规则作用于扫描根目录下的所有层级，不支持完整路径或任意通配符。Windows 忽略 ASCII 字母大小写。清空并保存可恢复完整扫描。
11. 「刷新所选」或 F5 更新所选目录，选中文件则更新其父目录。「刷新全部」或 Ctrl+F5 更新整个扫描根目录。未选择子目录、变更规则、使用磁盘占用模式或上次有读取异常时，会全量刷新。刷新时保留上次结果，目标目录已不存在时可改为刷新父目录或全部。
12. 在文件「属性」中，「扫描大小」或「计入占用」来自当前扫描快照。逻辑大小、磁盘占用、硬链接数及文件属性在打开弹窗时读取。硬链接去重或文件变化都可能导致两个值不同。Windows 显示隐藏、系统、只读、压缩、稀疏文件等标记，Unix 显示权限位。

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

完整路线图见 [ROADMAP.md](ROADMAP.md)。当前已完成：A1 大文件 Top N、A2 老文件分析、A3 分布统计、C1 CSV 导出、F3 符号链接不跟随。Everything 加速（A4）为暂缓的可选方案，WebDAV 支持直接访问，SFTP、S3 和 Azure Blob 使用本机 rclone 连接。

---

## 已知限制

- macOS 标题栏沿用系统标准红绿灯，界面细节（如紧凑行高）与 Windows / Linux 略有差异。
- macOS 需通过 `.app` 启动才能无控制台；直接运行裸二进制或 `cargo run` 会显示终端。
- Linux 版依赖 X11 / Wayland 桌面环境与字体配置，纯终端环境无法启动 GUI；应用内自动更新需要系统自带 `unzip`。
- 默认按逻辑大小快速扫描。点击信息栏的「逻辑大小 ⇄」切换到「磁盘占用」，已有结果会重新扫描。此模式逐文件读取分配信息，速度较慢。硬链接保留所有路径，空间只计入排序最前的路径，扫描结束后校正汇总。读取失败项不计入总量，请核对异常数。
- 不跟随符号链接。磁盘占用仅统计文件，不含目录元数据，也不识别写时复制的共享块，不能直接作为可释放空间。
- 最后访问时间依赖操作系统和文件系统策略，可能不准确。
- 仅在本地扫描结果中支持确认后移至回收站。没有永久删除、移动和重命名操作，网络结果与离线快照保持只读。
- Everything 秒搜、系统右键集成和命令行模式仍暂缓。

---

## 测试

```bash
cargo test
```

目前包含 scanner、treemap、analysis、config、platform 等模块的单元测试，覆盖聚合大小、取消扫描、Treemap 覆盖与无重叠、Top N、筛选、分布聚合、CSV 转义、配置解析和平台策略。扫描本机真实目录的性能探测测试默认 `#[ignore]`，需要时用 `cargo test --offline perf_probe -- --ignored --nocapture` 运行。设置 `TREESZ_TEST_DIR` 为含 2048 个以上直接子项且扫描期间保持不变的可读目录，再运行 `cargo test --offline large_directory_matches -- --ignored`，可逐项比对系统枚举和扫描结果。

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

## 工具栏使用说明

### 网络扫描

点击磁盘首页「网络扫描」或「工具」→「网络扫描」，输入目标后点「连接扫描」。工具只请求列举目录和文件元数据，不下载文件内容。网络结果仅按逻辑大小统计，可分析、导出和保存快照。需要重新获取时，再次点击「连接扫描」。

| 场景 | 输入示例 | 条件 |
| --- | --- | --- |
| 本地、映射盘、SMB | `\\server\share\folder` | 直接用主路径栏，依赖当前系统的访问权限 |
| WebDAV | `https://host.example/dav/team/` | 直连仅限免认证 HTTPS，不跟随重定向。仅回环测试允许 HTTP |
| SFTP 或需认证的 WebDAV | `rclone://work/team` | 预先在本机 rclone 配置名为 work 的连接 |
| S3、Azure Blob | `rclone://store/bucket/prefix` | store 是已配置连接，第二段填写桶或容器 |

rclone 为可选外部程序，需要在 PATH 中。使用已配置的连接名，至少两个字符，仅使用英文字母、数字、点、短横线和下划线，首字符为字母或数字。不要在地址内输入密码、密钥和签名查询串。程序不保存连接凭据，访问路径会进入历史和日志。

- 云端列举可能计费。选择尽量小的前缀。rclone 限制为每秒 4 次事务、4 个检查线程、连续 120 秒无进展时停止。排除规则在接收列表时生效，不能减少 rclone 已发出的列举请求。
- 直连 WebDAV 按层递归，单次请求 15 秒超时，网络故障、限流或服务器错误最多重试两次。每个目录的 XML 限 32 MiB。无法读取、不完整或路径异常的响应不会作为成功结果展示。
- 远程对象层级超过 256、包含反斜杠、冒号、控制字符或同名对象与目录冲突时会提示失败。网络和离线快照结果禁止调用本地打开、属性、重复检测、实时监控或定时报告。

### 实时监控和定时报告

- 本地扫描结束后点「工具」→「实时监控」。启用时先校准，事件静默 850 毫秒或持续写入满 5 秒后合并处理，优先刷新公共父目录。监控期间每 10 分钟全量校准。磁盘占用、已有读取错误或无法定位父目录时全量刷新。分支被移走会回退到根目录。信息栏显示累计处理的事件数，事件数和变化文件数可能不同。
- 在「导出」→「每小时生成报告」选择输出目录后，每小时全量扫描一次，成功后生成带时间戳的独立 HTML。建议保存到扫描范围以外。忙时顺延，程序退出、取消扫描、切换扫描源或主动停止后结束，不注册系统任务。
- 两项功能默认关闭。映射盘或 SMB 是否提供可靠的变更通知取决于文件系统和服务端。云存储不会自动轮询。

### 筛选、分析和快照

- 在目录列表上方的搜索栏组合输入 `ext:zip,7z min:10 max:500 days:30 path:cache`，条件之间按空格做 AND。大小单位 MiB，边界包含在内。days 按最后修改距今的整天数下限。支持 `from:2026-01-01 to:2026-12-31`、`type:图片`、`*.log`、`re:^cache.*$`。从「筛选」菜单保存和恢复一组条件，清空输入可恢复目录树。
- 可切换父目录或整棵树的占比，树图按大小、文件类型或修改年龄着色。树图每页最多 48 项，左右翻页可以查看小项，各页面积按当前页重新分配，百分比仍按父目录计算。
- 「文件分类与开发空间」按文件类型汇总，另按目录名识别依赖、构建目录和缓存。嵌套仅计算最外层，估算值并不代表可以安全清理的空间。
- 「查找重复文件」仅在本地逻辑大小模式主动开启。排除空文件、重复硬链接和扫描后已变化的文件，按大小、前 8 KiB 和完整 SHA-256 筛选，再逐字节确认。只读，不执行删除。读取云盘占位文件可能触发下载。
- 「保存快照」生成 .treesz 文件。「打开快照」离线浏览。「对比快照」选择旧快照，以当前结果为新值。按变化绝对值排序，图中最多展示前 80 个有大小变化的文件。目录与文件行不要相加。不同根目录、排除条件、统计模式或存在未读项时拒绝比较。快照只包含元数据，不备份文件内容。
- 「扫描历史」显示最近 100 次扫描与刷新汇总，独立保存在配置目录的 history.jsonl 中。首页的清空记录只影响最近目录。快照和报告可能包含完整路径，请妥善保管。
- 「导出报告 HTML」包含当前扫描根的直接子项汇总表与前 100 项 SVG 树图，离线可看。标题栏外观菜单切换中、英、韩，覆盖主要导航和 HTML 报告，部分提示仍为中文。

### 更新校验

程序内下载要求存在匹配平台的安装包和发布资产的 SHA-256 摘要，否则转至发布页手动选择。下载失败最多重试两次。可用空间按压缩包长度估算，临时目录按四倍预留检查。Windows 和 Linux 替换前备份原程序，复制失败时尝试还原。

签名验证需在编译时设置 TREESZ_UPDATE_PUBLIC_KEY 为 32 字节 Ed25519 公钥的十六进制串，发布方在同一版本上传同名 .zip.sig 原始签名，对压缩包 SHA-256 的 32 个原始字节签名。未配置公钥时仅校验摘要，不提供独立签名验证。

## 许可证

项目暂未指定开源许可证；如需明确授权条款，请补充 `LICENSE` 文件。
