# TreeSZ 项目规则

> 会话启动自动加载。本文件是唯一规则源；进度看 `ROADMAP.md`，每日流水看 `.workbuddy/memory/`。
> 定位：Rust 2024 + GPUI 的跨平台目录空间分析器，Windows / macOS / Linux 三端发布；小巧高效是硬指标。

## 技术栈

- 语言：Rust 2024 Edition。
- UI：`gpui-kit =0.11.0`（精确锁定，勿随意升级）。
- 其它依赖：`rayon`（并行扫描）、`rfd`（文件对话框）、`raw-window-handle 0.6`、`reqwest 0.12`（`blocking` + `json`）、`serde`。构建依赖 `embed-resource 3.0`。
- Release profile：`opt-level="s"`、thin LTO、`panic="abort"`、`strip=symbols`；产物约 14 MB、Windows GUI 子系统无控制台。
- **平台层**：`src/platform.rs` 统一封装三端差异（退出策略、标题栏、窗口拖拽/缩放、文件管理器定位、更新包后缀）。`Platform::current()` 编译期决议；新增平台同步这里 + `release.yml` 资产名。勿启用 `gpui-fast`（Windows 专用）。
- **资产命名**：`treesz-v<版本>-windows-x64.zip` / `-macos-arm64.zip` / `-macos-x64.zip` / `-linux-x64.zip`；macOS 另有可拖拽 DMG。改为新平台时同步 `platform::release_asset_suffix()` 的测试断言。
- **Linux 编译依赖**：`libxkbcommon-dev libxkbcommon-x11-dev libwayland-dev libx11-dev libfontconfig1-dev libfreetype6-dev libssl-dev pkg-config cmake libudev-dev unzip`（CI 已配置，本地实测需装）。缺 `libxkbcommon-x11-dev` 会导致链接报 `unable to find library -lxkbcommon-x11`。

## 目录结构

```text
src/
├── main.rs       # UI、标题栏、更新检查与下载（超大单文件）
├── scanner.rs    # 并行扫描、聚合、取消
├── analysis.rs   # Top N、老文件、分布统计、CSV
├── treemap.rs    # Squarified 布局
├── format.rs     # 体积/数量/日期格式化
├── config.rs     # 配置持久化
├── logging.rs    # 零依赖本地文件日志
└── platform.rs   # 三端平台差异兼容层（窗口/退出/更新/资产命名）
assets/            # 应用图标（ico / icns）
scripts/           # package-macos.sh：macOS .app/DMG 打包
build.rs           # 嵌入图标
.github/workflows/ci.yml       # push/PR 三平台 verify（check/test/clippy/build）
.github/workflows/release.yml  # 打 tag 三平台构建发布
```

- `local/` 放本地分析/调研文档，**永不上传 git**，`dist/` 为打包中间产物也忽略。
- `target/`、`.workbuddy/`、`*.log` 都在 `.gitignore`，不提交。
- 运行时产物：日志/配置/下载目录按平台走 `platform.rs`（Windows `%APPDATA%`；macOS `~/Library/Application Support` 与 `~/Library/Logs`；Linux `~/.config`）。

## 编码规矩

1. 加依赖前先论证必要性；能用标准库实现就不引第三方。
2. 构建、检查、测试一律加 `--offline`。
3. `main.rs` 里不要加 `#[cfg(test)]` 模块——会触发编译器递归限制且与 clippy 冲突。测试写在各自模块里。
4. `this.update(...)` 返回 `Result`，必须用 `let _ =` 显式忽略；传给 `logging::*` 的 `format!` 结果不要再加 `&`。
5. `reqwest::blocking::Response` 没有 `chunk()`，分块下载用 `Read::read` + 固定 buffer。网络 IO 放后台线程，进度用 `Arc<AtomicU64>` 传给 UI。
6. 日志统一走 `logging::{info,warn,error}`，关键路径（启动/退出、扫描、错误、更新检查）都要留日志。
7. 只做分析展示：不提供删除/移动/重命名，不跟随符号链接。
8. 引入新库时先查本机 registry 源码确认 API 签名，不要照抄网上旧片段。

## 已知坑

- Release 是 `panic="abort"`：panic 可能来不及 flush 就退出，所以日志每条立即刷盘。
- GitHub API 用 `curl` 加随机 `nocache` 参数核验，避免缓存干扰；`gh` CLI 未登录，但 git 凭证可正常 push。
- 严格区分「用户拍板」与「AI 建议」：未经同意，不把建议写成项目决定或待办。

## 质量门禁

改动完成后依次跑：

```bash
cargo test --offline
cargo clippy --offline --all-targets -- -D warnings   # 必须零警告
cargo build --release --offline
```

涉及 UI 或启动逻辑的改动，再做一次启动冒烟：看进程是否存活、日志是否正常写入。

## 发版流程

推送 `v*` tag 触发 `.github/workflows/release.yml` 自动发布。固定步骤：

1. 确认工作区干净、远端状态正常。
2. bump `Cargo.toml` 的 `version`，再 `cargo check --offline` 同步 `Cargo.lock`。
3. 跑上面的质量门禁。
4. commit → `git tag -a vX.Y.Z -m "vX.Y.Z"` → push main 和 tag。
5. 等 GitHub Actions 完成（三平台 + 三构建约 8–12 分钟），用 `curl` + `nocache` 核验 `conclusion=success`（含 verify 矩阵三平台全绿）。
6. 核验 `releases/tags/vX.Y.Z` 附件含 windows/macos-arm64/macos-x64/linux-x64 四份 zip + 两份 DMG、`releases/latest` 指向新版本（应用内更新依赖 latest 端点）。

提交信息用 Conventional Commit（`feat/fix/chore/docs`），中文正文写清楚改了什么。

## 更新机制

- 启动时静默检查（`check_update(false)`），不弹窗。
- 标题栏只由 `check-update` 一个按钮承担全部状态（检查中 → 已是最新约 5 秒恢复 → 新版本 vX 高亮 → 检查失败），**不再渲染第二个 badge**；有新版本时点击直接打开下载弹窗。macOS 用系统红绿灯，不绘制自绘窗口按钮。
- 手动点「检查更新」打开弹窗；弹窗内「下载并安装」下载 release zip 到下载目录，先写 `.part` 再原子改名，然后 `platform::prepare_update()` 解压 + 生成替换脚本，启动脚本后 `cx.quit()`，脚本等待旧进程退出→替换→重启。asset 按 `platform::release_asset_suffix()` 精确匹配本平台。Linux 更新依赖 `unzip`。
- 状态栏右下角常驻当前版本 `v<version>`（弱色），始终可见，便于核对是否为最新。

## 协作约定

- 用简体中文回复，直接给结论和可执行步骤，不堆客套话。
- 先查文件、上下文再提问，带着事实或明确选项来找用户。
- 删除文件、改核心规则、对外发布、花钱前先确认。
- 完成实质工作后，把有长期价值的内容追加到 `.workbuddy/memory/YYYY-MM-DD.md`，只记结论与决策。
- 用户偏好先手动测试再决定发版；给出构建产物路径，不擅自发版。

## 维护本文件

随项目演进自动提炼：新增功能/模块、改动约定、踩到新坑、发版完成后，主动把长期有效的内容更新进来，同时删掉过时内容。保持单一来源、内容精炼、排版易读；不要记流水账和临时状态。规则只改这里，`CLAUDE.md` 仅做指向。
