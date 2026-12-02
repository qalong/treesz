# TreeSZ 项目规则（AGENTS.md）

> 给每次会话的 AI：本文件是 TreeSZ 的长期规约，由 WorkBuddy / Claude Code 在会话启动时自动加载，无需用户重复交代。
> 项目目标：用 Rust + GPUI 从零实现一个快速看清磁盘空间占用的 Windows 桌面工具。
> **规则与进度分离**：稳定规矩留在本文件；动态进度看 `ROADMAP.md`；每日流水看 `.workbuddy/memory/YYYY-MM-DD.md`。本文件只放长期不变的内容。

---

## 1. 项目定位与技术栈

- **产品**：TreeSZ，目录空间分析器。当前版本以 `Cargo.toml` 的 `version` 为准（现已 0.1.2），目标平台 Windows 10/11，GUI 子系统无控制台窗口。
- **语言/工具链**：Rust 2024 Edition，建议 1.85+；构建一律走 `--offline`（依赖已在本地 registry，避免无谓网络请求）。
- **核心依赖**：`gpui-kit =0.11.0`（**精确锁定，勿随意升级**，其 API 与组件行为对版本敏感）、`rayon`（并行扫描）、`rfd`（文件对话框）、`raw-window-handle 0.6`（窗口句柄）、`reqwest 0.12`（`blocking` + `json`）、`serde`（配置/API 反序列化）。构建依赖 `embed-resource 3.0`（嵌入图标）。
- **Release profile**：`opt-level = "s"`、`lto = "thin"`、`codegen-units = 4`、`panic = "abort"`、`strip = "symbols"`。**用户反复强调程序要小巧高效**：新增依赖前先论证必要性，能用标准库实现就不引第三方（本地日志即零依赖手写）。

---

## 2. 目录结构与文件职责

```text
src/
├── main.rs       # UI、交互、窗口与标题栏、更新检查与下载（超大单文件，约 3700 行）
├── scanner.rs    # 文件系统并行扫描、聚合、取消
├── analysis.rs   # Top N、老文件、分布统计、CSV 字段转义
├── treemap.rs    # Squarified Treemap 布局算法
├── format.rs     # 体积、数量、日期格式化
├── config.rs     # 主题/配色/列宽/面板/窗口/路径持久化（%APPDATA%\treesz\config.ini）
└── logging.rs    # 零依赖本地文件日志
assets/           # 应用图标（treesz.png 源文件、treesz.ico 多尺寸）
build.rs          # embed-resource 嵌入图标
.github/workflows/release.yml  # 打 v* tag 自动构建发布
```

- `local/`：**本地分析/调研/提示词文档，永不上传 git**（已在 `.gitignore`）。新产生的不相干文档一律放这里。
- `target/`、`.workbuddy/`、`*.log`：均在 `.gitignore`，不提交。
- 可执行文件运行时产物：日志写 exe 同目录 `logs/treesz.log`；更新包下载到 `%USERPROFILE%\Downloads\`。

---

## 3. 编码约定（硬规矩）

1. **小巧高效优先**：拒绝在线日志服务/重型中间库（曾评估 GlitchTip+Sentry 后主动撤回）。功能实现优先复用已有依赖与标准库。
2. **构建/检查/测试一律 `--offline`**：`cargo test --offline`、`cargo clippy --offline --all-targets -- -D warnings`、`cargo build --release --offline`。
3. **质量门禁**：改动后必须 clippy 零警告 + 全部单测通过 + release 构建成功；涉及 UI/启动的行为再做启动冒烟（看日志与进程存活）。
4. **单文件 main.rs 的编译限制**：
   - 在 `main.rs` 里直接加 `#[cfg(test)] mod` 会触发编译器递归限制并与 clippy 冲突，**不要在该文件里加测试模块**；测试写在 `analysis/config/scanner/treemap` 各自模块内。
   - `this.update(cx, |view, cx| {...})` 返回 `Result`，在 `-D warnings` 下必须用 `let _ =` 显式忽略。
   - 传给 `logging::info/warn/error` 的 `format!` 结果别再加多余的 `&`（clippy 会报 needless_borrow）。
5. **网络/下载**：`reqwest::blocking::Response` 没有 `chunk()`，分块下载要用 `Read::read` + 固定 buffer；后台线程做网络 IO，UI 线程只通过 `Arc<AtomicU64>` 读进度。
6. **不破坏性操作**：工具只做分析展示，不提供删除/移动/重命名；不跟随符号链接；硬链接可能重复计入体积（已知限制）。
7. **日志约定**：统一走 `crate::logging::{info,warn,error}`，不要散落 `println!`/`eprintln!`；关键路径（启动/退出、扫描开始/完成、错误、更新检查）要留日志。

---

## 4. 已知陷阱（踩过的坑，别再踩）

- **Release 是 `panic = "abort"`**：panic hook 会记录事件，但进程可能来不及 flush 就 abort。日志模块因此每条立即刷盘，新增关键事件务必走该模块。
- **网络客户端版本 API 漂移**：`sentry 0.49` 的 `ClientOptions` 是 `#[non_exhaustive]` 且无 `traces_sample_rate` 字段（改为 builder）——引入新库时先查本机 registry 源码确认签名，不要照抄网上旧片段。
- **公开 API 缓存**：`WebFetch` 查 GitHub Releases / Actions 有约 15 分钟缓存，核验发版结果要用 `curl` 加随机 `nocache` 参数或直接查 `releases/tags/<tag>` 端点。
- **gh CLI 未登录**：但 `git` 凭证可正常 push；核验发布结果用 curl + GitHub 公开 API，不依赖 gh。
- **注意区分用户拍板与 AI 建议**：未经用户明确同意，不要把"建议"写成项目决定或待办。

---

## 5. 测试与质量门禁

```bash
cargo test --offline                          # 13 项通过、1 项 perf_probe 默认忽略
cargo test --offline perf_probe -- --ignored --nocapture   # 需要时跑性能探测
cargo clippy --offline --all-targets -- -D warnings         # 必须零警告
cargo build --release --offline                             # 产物约 14 MB，PE subsystem=2（GUI）
```

覆盖：scanner 聚合/取消、treemap 覆盖无重叠、analysis Top N/老文件/分布/CSV 转义、config 解析。

---

## 6. 构建与发版流程

推送 `v*` tag（如 `v0.1.2`）触发 `.github/workflows/release.yml` 自动构建并附加 Release zip。发版步骤固定为：

1. 确认工作区干净、远端状态（`git status`、`git ls-remote origin HEAD`）。
2. bump 版本：`Cargo.toml` 的 `version`，再 `cargo check --offline` 让 `Cargo.lock` 同步。
3. 跑完整质量门禁（见第 5 节）。
4. `git commit` → `git tag -a vX.Y.Z -m "vX.Y.Z"` → `git push origin main` → `git push origin vX.Y.Z`。
5. 等 GitHub Actions（约 5–8 分钟），用 `curl` + `nocache` 参数核验 run 的 `conclusion=success`。
6. 核验 `releases/tags/vX.Y.Z` 附件存在、`releases/latest` 指向新版本（应用内更新依赖 latest 端点）。

提交信息：Conventional Commit 风格（`feat:` / `fix:` / `chore:` / `docs:`），中文正文写清楚改了什么，多项改动分点列出。

---

## 7. 本地日志与自动更新

- **本地日志**（`src/logging.rs`）：零依赖，写 exe 同目录 `logs/treesz.log`，不可写时回退 `%APPDATA%/treesz/logs/`；超 1 MiB 轮转为 `treesz.log.1`；每条立即 flush；安装 panic hook。Windows 用 `GetLocalTime` 记本地时间。
- **自动更新**：启动时静默 `check_update(false)`，不弹窗；标题栏「检查更新」按钮随状态变化：检查中 / 已是最新（约 5 秒后自动恢复默认，弹窗打开时不清除）/ 新版本 vX（高亮，可点角标）/ 检查失败（tooltip 显示原因）。
- 手动检查 `check_update(true)` 打开弹窗；弹窗「下载更新」直接下载 release 资产 zip 到 Downloads，先写 `.part` 再原子改名，完成后可「打开文件夹」。解析 `GithubRelease.assets` 优先选 `windows-x64.zip`。

---

## 8. 沟通与工作方式

- 用简体中文回复；直接给结论与可执行步骤，不堆客套话。
- 先查文件/上下文再提问；带查到的事实或明确选项来找用户，不把检索甩回给用户。
- 执行前区分动作风险：读文件/本地构建可自主；删除文件、改核心规则、对外发布/花钱要先确认。
- 完成实质性工作后，把有长期价值的内容追加到 `.workbuddy/memory/YYYY-MM-DD.md`（只记结论与决策，不记临时路径/工具报错）。
- 用户偏好亲自手动测试再决定发版；给出构建产物路径让其验证，未明确指示不擅自发版。
